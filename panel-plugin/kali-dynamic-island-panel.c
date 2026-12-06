#include <errno.h>
#include <gtk/gtk.h>
#include <libxfce4panel/libxfce4panel.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/socket.h>
#include <sys/time.h>
#include <sys/un.h>
#include <unistd.h>

#define KDI_DEFAULT_SLOT_WIDTH 268

typedef struct {
    XfcePanelPlugin *plugin;
    GtkWidget *slot;
    GPid spawned_pid;
    gboolean owns_child;
    guint retry_timer_id;
    int retry_count;
    int last_cx;
    int last_top_y;
    int last_w;
    int last_h;
} KdiPanelPlugin;

static void get_socket_path(char *out, size_t out_len) {
    const char *runtime_dir = g_get_user_runtime_dir();
    if (runtime_dir && runtime_dir[0] != '\0') {
        snprintf(out, out_len, "%s/kali-dynamic-island.sock", runtime_dir);
    } else {
        snprintf(out, out_len, "/tmp/kali-dynamic-island-%u.sock", (unsigned)getuid());
    }
}

static gboolean send_ipc_line(const char *line, gboolean expect_reply) {
    char sock_path[256];
    get_socket_path(sock_path, sizeof(sock_path));

    int fd = socket(AF_UNIX, SOCK_STREAM, 0);
    if (fd < 0) {
        return FALSE;
    }

    struct timeval tv;
    tv.tv_sec = 0;
    tv.tv_usec = 80000; /* 80ms cap so xfce4-panel never stalls */
    setsockopt(fd, SOL_SOCKET, SO_SNDTIMEO, &tv, sizeof(tv));
    setsockopt(fd, SOL_SOCKET, SO_RCVTIMEO, &tv, sizeof(tv));

    struct sockaddr_un addr;
    memset(&addr, 0, sizeof(addr));
    addr.sun_family = AF_UNIX;
    if (strlen(sock_path) >= sizeof(addr.sun_path)) {
        close(fd);
        return FALSE;
    }
    snprintf(addr.sun_path, sizeof(addr.sun_path), "%s", sock_path);

    if (connect(fd, (struct sockaddr *)&addr, sizeof(addr)) != 0) {
        close(fd);
        return FALSE;
    }

    size_t len = strlen(line);
    ssize_t written = send(fd, line, len, MSG_NOSIGNAL);
    if (written < 0 || (size_t)written != len) {
        close(fd);
        return FALSE;
    }

    gboolean ok = TRUE;
    if (expect_reply) {
        char buf[32];
        ssize_t n = recv(fd, buf, sizeof(buf) - 1, 0);
        if (n <= 0) {
            ok = FALSE;
        }
    }

    close(fd);
    return ok;
}

static void spawn_daemon_if_needed(KdiPanelPlugin *kdi) {
    if (send_ipc_line("PING\n", TRUE)) {
        return;
    }

    const char *bin_path = g_file_test("/usr/bin/kali-dynamic-island", G_FILE_TEST_IS_EXECUTABLE)
                               ? "/usr/bin/kali-dynamic-island"
                               : "kali-dynamic-island";
    char *argv[] = {(char *)bin_path, (char *)"--panel-dock", NULL};
    GError *err = NULL;

    if (g_spawn_async(
            NULL,
            argv,
            NULL,
            G_SPAWN_SEARCH_PATH | G_SPAWN_DO_NOT_REAP_CHILD,
            NULL,
            NULL,
            &kdi->spawned_pid,
            &err)) {
        kdi->owns_child = TRUE;
    } else if (err) {
        g_warning("kali-dynamic-island-panel: failed to spawn daemon: %s", err->message);
        g_error_free(err);
    }
}

static gboolean compute_slot_screen_rect(GtkWidget *slot, int *cx, int *top_y, int *w, int *h) {
    if (!gtk_widget_get_realized(slot)) {
        return FALSE;
    }

    GtkWidget *toplevel = gtk_widget_get_toplevel(slot);
    if (!toplevel || !gtk_widget_get_realized(toplevel)) {
        return FALSE;
    }

    GdkWindow *top_gdk = gtk_widget_get_window(toplevel);
    if (!top_gdk) {
        return FALSE;
    }

    int win_x = 0;
    int win_y = 0;
    gdk_window_get_origin(top_gdk, &win_x, &win_y);

    int rel_x = 0;
    int rel_y = 0;
    if (!gtk_widget_translate_coordinates(slot, toplevel, 0, 0, &rel_x, &rel_y)) {
        return FALSE;
    }

    GtkAllocation alloc;
    gtk_widget_get_allocation(slot, &alloc);
    if (alloc.width <= 1 || alloc.height <= 1) {
        return FALSE;
    }

    *cx = win_x + rel_x + alloc.width / 2;
    *top_y = win_y + rel_y + 2;
    *w = alloc.width;
    *h = alloc.height;
    return TRUE;
}

static gboolean push_dock_coords(KdiPanelPlugin *kdi, gboolean force) {
    int cx = 0;
    int top_y = 0;
    int w = 0;
    int h = 0;
    if (!compute_slot_screen_rect(kdi->slot, &cx, &top_y, &w, &h)) {
        return FALSE;
    }

    if (!force && cx == kdi->last_cx && top_y == kdi->last_top_y && w == kdi->last_w &&
        h == kdi->last_h) {
        return TRUE;
    }

    char cmd[128];
    snprintf(cmd, sizeof(cmd), "DOCK %d %d %d %d\n", cx, top_y, w, h);
    if (send_ipc_line(cmd, FALSE)) {
        kdi->last_cx = cx;
        kdi->last_top_y = top_y;
        kdi->last_w = w;
        kdi->last_h = h;
        return TRUE;
    }
    return FALSE;
}

static gboolean on_retry_timer(gpointer data) {
    KdiPanelPlugin *kdi = (KdiPanelPlugin *)data;
    if (push_dock_coords(kdi, TRUE) || kdi->retry_count >= 15) {
        kdi->retry_timer_id = 0;
        return G_SOURCE_REMOVE;
    }
    kdi->retry_count++;
    return G_SOURCE_CONTINUE;
}

static void schedule_sync(KdiPanelPlugin *kdi) {
    if (!push_dock_coords(kdi, FALSE) && kdi->retry_timer_id == 0) {
        kdi->retry_count = 0;
        kdi->retry_timer_id = g_timeout_add(250, on_retry_timer, kdi);
    }
}

static void on_slot_realize(GtkWidget *widget, gpointer data) {
    (void)widget;
    schedule_sync((KdiPanelPlugin *)data);
}

static void on_slot_size_allocate(GtkWidget *widget, GdkRectangle *alloc, gpointer data) {
    (void)widget;
    (void)alloc;
    schedule_sync((KdiPanelPlugin *)data);
}

static gboolean on_size_changed(XfcePanelPlugin *plugin, gint size, gpointer data) {
    KdiPanelPlugin *kdi = (KdiPanelPlugin *)data;
    GtkOrientation orientation = xfce_panel_plugin_get_orientation(plugin);
    if (orientation == GTK_ORIENTATION_HORIZONTAL) {
        gtk_widget_set_size_request(kdi->slot, KDI_DEFAULT_SLOT_WIDTH, size);
    } else {
        gtk_widget_set_size_request(kdi->slot, size, 48);
    }
    schedule_sync(kdi);
    return TRUE;
}

static void on_screen_position_changed(XfcePanelPlugin *plugin, gint position, gpointer data) {
    (void)plugin;
    (void)position;
    schedule_sync((KdiPanelPlugin *)data);
}

static void on_free_data(XfcePanelPlugin *plugin, gpointer data) {
    (void)plugin;
    KdiPanelPlugin *kdi = (KdiPanelPlugin *)data;

    if (kdi->retry_timer_id != 0) {
        g_source_remove(kdi->retry_timer_id);
        kdi->retry_timer_id = 0;
    }

    send_ipc_line("UNDOCK\n", FALSE);

    if (kdi->owns_child && kdi->spawned_pid > 0) {
        kill((pid_t)kdi->spawned_pid, SIGTERM);
        g_spawn_close_pid(kdi->spawned_pid);
        kdi->spawned_pid = 0;
    }

    g_free(kdi);
}

static void kdi_panel_construct(XfcePanelPlugin *plugin) {
    KdiPanelPlugin *kdi = g_new0(KdiPanelPlugin, 1);
    kdi->plugin = plugin;

    kdi->slot = gtk_event_box_new();
    gtk_event_box_set_visible_window(GTK_EVENT_BOX(kdi->slot), FALSE);
    gtk_widget_set_app_paintable(kdi->slot, TRUE);

    gint size = xfce_panel_plugin_get_size(plugin);
    gtk_widget_set_size_request(kdi->slot, KDI_DEFAULT_SLOT_WIDTH, size > 0 ? size : 34);

    gtk_container_add(GTK_CONTAINER(plugin), kdi->slot);
    gtk_widget_show(kdi->slot);

    g_signal_connect(kdi->slot, "realize", G_CALLBACK(on_slot_realize), kdi);
    g_signal_connect(kdi->slot, "size-allocate", G_CALLBACK(on_slot_size_allocate), kdi);
    g_signal_connect(plugin, "size-changed", G_CALLBACK(on_size_changed), kdi);
    g_signal_connect(plugin, "screen-position-changed", G_CALLBACK(on_screen_position_changed), kdi);
    g_signal_connect(plugin, "free-data", G_CALLBACK(on_free_data), kdi);

    spawn_daemon_if_needed(kdi);
    schedule_sync(kdi);
}

XFCE_PANEL_PLUGIN_REGISTER(kdi_panel_construct)
