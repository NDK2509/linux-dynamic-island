---
name: develop-linux-app
description: End-to-end multi-agent workflow to plan, implement, performance-audit, and verify Linux applications in Rust using autonomous subagents (linux-app-planner, rust-linux-developer, performance-reviewer). Tracks progress and generates structured reports in .reports/linux-apps/.
---

# Linux Application Development Workflow (Multi-Agent)

This skill orchestrates the full lifecycle of planning, implementing in Rust, performance-auditing, and documenting a Linux application or feature using specialized subagents.

---

## Orchestration Flow

```mermaid
flowchart TD
    UserReq["User Linux App Request"] --> Step1["Phase 1: Planning and Architecture (linux-app-planner)"]
    Step1 --> PlanOut["Architecture Spec, Perf Budget, Subtasks"]
    PlanOut --> Step2["Phase 2: Rust Implementation (rust-linux-developer)"]
    Step2 --> BuildOut["Compiled, Linted, Tested Rust Code"]
    BuildOut --> Step3["Phase 3: Performance Audit (performance-reviewer)"]
    Step3 --> Verdict{"Review Verdict?"}
    Verdict -- "Changes Requested" --> Step2
    Verdict -- "Approved" --> Step4["Phase 4: Report Generation (.reports/linux-apps/)"]
```

---

## Detailed Phase Runbook

### Phase 1: Architecture & Engineering Plan
* **Agent**: Invoke subagent `linux-app-planner`.
* **Action**:
  1. Pass the user's requirements, workspace path, existing project files (if any), and target Linux desktop/system constraints to `linux-app-planner`.
  2. Obtain the structured engineering plan containing:
     * Requirements and testable `Given / When / Then` acceptance criteria.
     * Target Linux distro, Wayland/X11/headless compatibility matrix, and native system dependencies.
     * Rust workspace/crate architecture, state machine, XDG/systemd integration, and edge-case fallbacks.
     * Explicit Performance Budget (startup time, idle CPU/wakeups, RSS memory, frame/input latency, release binary size).
     * Sequenced engineering subtasks (`SUBTASK-1`, `SUBTASK-2`, ...) with target files and done criteria.

### Phase 2: Rust Implementation & Verification
* **Agent**: Invoke subagent `rust-linux-developer`.
* **Action**:
  1. Provide `rust-linux-developer` with the planner's architecture spec, performance budget, and subtasks.
  2. Implement each subtask cleanly in idiomatic, safe Rust:
     * Keep domain logic decoupled from Linux IPC/display adapters and UI rendering.
     * Use native Linux APIs (`zbus`, `inotify`, PipeWire, Wayland/X11 bindings) instead of polling or repeated shell-outs.
     * Ensure zero blocking on UI/render threads and clean shutdown on `SIGINT`/`SIGTERM`.
  3. Require `rust-linux-developer` to run `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`, and `cargo build --release` (as applicable) and report all created/modified files.

### Phase 3: Performance & Systems Audit
* **Agent**: Invoke subagent `performance-reviewer`.
* **Action**:
  1. Pass the changed/added files, build output, and `linux-app-planner` performance budget to `performance-reviewer`.
  2. Audit CPU wakeups/idle behavior, memory allocations/RSS, UI frame pacing, blocking I/O/lock contention, Cargo dependency/release profile efficiency, and empirical measurements.
  3. If the verdict is `CHANGES REQUESTED` or `BLOCKED`:
     * Send the actionable findings back to the **existing** `rust-linux-developer` subagent via `send_message` to implement the fixes.
     * Re-run the audit with the **existing** `performance-reviewer` subagent via `send_message` until the verdict is `APPROVED`.

### Phase 4: Development Report Generation
* **Path**: Save the final report to `.reports/linux-apps/<app-or-feature-slug>-report.md`.
* Ensure `.reports/linux-apps/` exists before writing.
* Populate all sections of the Standard Linux App Report Template below using only verified facts, paths, and observed command/benchmark outputs.

---

## Standard Linux App Report Template

```markdown
# Linux App Report: [App or Feature Name]

- **Date**: [YYYY-MM-DD]
- **Target Environment**: [e.g. Debian/Kali Linux, Wayland (wlroots) / X11]
- **Status**: Completed & Verified
- **Agents Involved**: `linux-app-planner`, `rust-linux-developer`, `performance-reviewer`

## 1. Overview & Acceptance Criteria
[Brief summary of what was planned, built, and verified]

### Acceptance Criteria
- [x] Criterion 1
- [x] Criterion 2

## 2. Architecture & Compatibility Summary
- **Workspace / Crate Layout**: [Key crates and modules]
- **Display & System Stack**: [Wayland/X11/CLI/Daemon, D-Bus/PipeWire/systemd]
- **System Dependencies**: [Required `pkg-config` / `-dev` packages]

## 3. Files Added or Modified
| File Path | Action | Description |
| :--- | :--- | :--- |
| `Cargo.toml` | Added / Modified | Workspace, dependencies, and release profile |
| `src/main.rs` | Added / Modified | Application entry point and lifecycle |

## 4. Subtasks Completed
- [x] **SUBTASK-1**: Architecture, crate scaffolding, and configuration layer.
- [x] **SUBTASK-2**: Core state machine and Linux IPC/system adapters.
- [x] **SUBTASK-3**: UI / CLI / daemon integration and signal handling.
- [x] **SUBTASK-4**: Performance audit and optimization pass.

## 5. Performance Audit & Budget Sign-off
- **Reviewer Verdict**: `APPROVED`
- **Performance Score**: [X/10]

| Metric | Target Budget | Measured / Observed | Status |
| :--- | :--- | :--- | :--- |
| Cold Startup Latency | ... | ... | PASS |
| Idle CPU / Wakeups | ... | ... | PASS |
| Steady-State RSS | ... | ... | PASS |
| Release Binary Size | ... | ... | PASS |

## 6. Build, Test & Runtime Verification Notes
- `cargo fmt --check`: [PASS]
- `cargo clippy --all-targets -- -D warnings`: [PASS]
- `cargo test`: [PASS — N passed]
- `cargo build --release`: [PASS — binary size]
- [Run/packaging instructions and any environment caveats]
```
