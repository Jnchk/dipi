# Workspace Checkpoints / Change Review — Requirements & Design

Status: **Planned (not implemented)**. This document is the authoritative specification for the future implementation of this feature. Read `AGENTS.md`, `DECISIONS.md`, and the existing TUI/serve protocol constraints before implementing.

Goal: add workspace-level change review ("Workspace Checkpoints") to dipi. Changes written to the workspace by the AI or other processes can be listed at any time, diffed, and per-file or fully confirmed (Keep) or reverted (Revert) to the last confirmation point. **This feature does not use the phase-1 tool-level snapshots and does not use a CoW/overlayfs sandbox. It directly implements phase 2: workspace baseline + change scan + diff + Keep/Revert.**

---

## 1. Background and Decision History

### 1.1 User requirement

The user observed the AI editing experience in VS Code:

- It knows which files were modified;
- It can show a diff for each file against its pre-edit content at any time;
- Before the user clicks Keep/Accept, the change record remains and can be reverted;
- After the user clicks Keep/Accept, the change record is cleared and the next diff starts from the new confirmation point.

The user wants equivalent behavior in dipi, and wants it to eventually cover file side effects from `bash` commands (scripts, `sed`, redirections, generated build files, etc.), not only changes made through `write`/`edit` tools.

### 1.2 How VS Code does it (background, not a target to copy literally)

VS Code itself does not automatically know which files an AI changed. The capability comes from extensions or version control:

1. Before the first edit to a file, the AI extension saves an original content snapshot (baseline);
2. The extension maintains a `path -> baseline` change ledger;
3. It shows diffs with `vscode.diff(originalUri, currentUri)`, where the original URI is backed by `TextDocumentContentProvider` / a virtual document;
4. On Keep, it clears the file record / advances the baseline;
5. On Revert, it writes the original content back; open editor buffers must be synchronized.

VS Code's built-in Local History/Timeline saves snapshots on save; it is not an AI confirmation-point review model. Source Control (Git) is a separate workspace diff provider.

### 1.3 The three phases discussed and the final choice

During the discussion we compared:

- **Phase 1: tool-level snapshots**
  - Intercept `write`/`edit` tools and save the target file's original content before modifying it.
  - Pros: simple, cheap, per-tool attribution;
  - Cons: does not cover `bash` side effects.
- **Phase 2: workspace-level baselines**
  - Build a workspace file baseline manifest / content store;
  - Allow any process to modify the workspace freely while running;
  - Compare the current workspace with the baseline when listing, confirming, or reverting.
  - Pros: captures all on-disk file changes from `write`/`edit`/`bash`/build scripts;
  - Cons: may include user/external process changes (workspace-level semantics), and needs performance, conflict, and large-workspace handling.
- **Phase 3: CoW sandbox**
  - CoW workspaces such as Linux overlayfs/btrfs;
  - Stronger isolation and complete file-side-effect capture; a future enhancement.
  - But CoW alone is not a security sandbox; security isolation also needs namespaces/Landlock/seccomp/VM, etc., and Windows/macOS support differs substantially.

**Final decision: design and plan phase 2 only as the direct target for future implementation:**

- Do not implement phase-1 tool-level snapshots as a prerequisite;
- Do not implement CoW/overlay/container/VM sandboxes;
- Implement a cross-platform pure-Rust workspace baseline, scan, diff, Keep, and Revert;
- The first version does not depend on an external `git` binary and does not add new dependencies (reuse existing `sha2`/`walkdir`/`serde`, etc.; `dipi-core` needs to add `sha2.workspace = true`);
- Store file snapshots under `<agent_dir>/checkpoints/`; do not write them into session JSONL.

### 1.4 Relationship to existing features

- This does not replace the existing transcript fold stats `✎ N file(s) modified` (derived from successful `write`/`edit` tool calls; see `AGENTS.md`). Workspace Checkpoints is an independent, workspace-level change review feature.
- Do not change the behavior, arguments, return values, or success criteria of existing `write`/`edit`/`bash` tools.
- Do not change compaction, retries, or session JSONL format.
- The first version adds no settings (no new keys in `settings.json`); use fixed constants and built-in exclude rules.

---

## 2. Functional Requirements

### 2.1 Goals (must implement)

1. **Baseline creation**
   - Before the first agent turn, create a workspace baseline snapshot for the current session cwd;
   - When cwd changes via `cd`/`/cd`, register the new directory as a root and create a baseline (or reuse an existing covering root);
   - Persist baselines to disk so they survive serve/TUI restarts, reconnects, and session resume.

2. **Change detection**
   - Compare the current on-disk workspace with the baseline and list:
     - Added files;
     - Modified files;
     - Deleted files;
     - Type changes (TypeChanged, e.g. file ↔ symlink);
   - Cover changes made by any process (including `bash`/scripts/build tools), not only `write`/`edit`;
   - Detect binary files (show a "binary file changed" indication instead of a text diff);
   - Detect binary content changes and executable-bit changes; record symbolic links by target and do not follow directory symlinks.

3. **Diff viewing**
   - Return a unified line diff for a changed file;
   - Support added files (baseline side is `/dev/null`) and deleted files (current side is `/dev/null`);
   - Text diffs include line numbers/context and have output limits so huge files cannot hang the UI.

4. **Keep**
   - `Keep` one file: write its current state into the new baseline and clear that file from pending;
   - `Keep all`: advance the selected root/all roots to the current workspace state;
   - Support independent per-file confirmation (keeping file A does not affect pending file B).

5. **Revert**
   - `Revert` one file: restore baseline content; delete added files; restore deleted files; restore original type on type changes;
   - `Revert all`: restore all current changes to baseline state;
   - Conflict detection: if a file was modified again after the user viewed it, refuse to overwrite by default and return a conflict; require refreshing and re-confirming or an explicit `force`.

6. **Persistence and isolation**
   - Each session gets an independent checkpoint store namespaced by session id;
   - `state.json` and blobs use atomic writes;
   - Remove the corresponding checkpoint store when a session is deleted;
   - Session switch/new/resume keeps the correct checkpoint store and never mixes sessions.

7. **RPC/protocol interface**
   - Add `workspace_changes`, `workspace_diff`, `workspace_keep`, `workspace_revert` to `modes::dispatch_command`;
   - Embedded mode, JSON/RPC, `dipi serve`, WebSocket, and future clients share the same commands.

8. **TUI review UI**
   - Add the `/changes` slash command;
   - Show the changed-file list, status, diff view, and per-file/all Keep/Revert;
   - All UI text must be English;
   - Do not break existing TUI mouse selection, folding, scrolling, input, or modal behavior.

### 2.2 Non-goals (explicitly out of scope)

- No CoW/overlayfs/btrfs/APFS clone/container/VM/OS sandbox;
- No phase-1 "undo each individual tool call" snapshots;
- Do not distinguish "AI changes" from "user/other process changes": this is workspace-level semantics; any on-disk workspace change since the last confirmation appears in the diff;
- Do not track files outside registered workspace roots (e.g. absolute writes outside cwd, or bash doing `cd` outside and writing there), unless extra roots or a sandbox are added later;
- Do not track network, database, remote API, process memory, or other non-file side effects;
- Do not run a continuous background scanner (scan live on command/RPC request);
- Do not keep a history chain after confirmation for undoing Keep (old baseline blobs may be reclaimed; version history is a future enhancement);
- Do not track empty-directory additions/deletions (empty directories are not changes; Revert may leave empty parent directories in the MVP);
- Do not depend on an external `git` binary or touch the project `.git`.

### 2.3 User workflow

```text
User starts/resumes a session and sends a prompt
  -> AgentSession ensures a baseline exists for the current cwd before the first model/tool call
  -> Agent modifies the workspace via write/edit/bash
  -> User runs `/changes` or RPC workspace_changes
  -> Result lists modified/added/deleted files since the last confirmed baseline
  -> User views a file diff (workspace_diff)
  -> Keep one file / Keep all: advance baseline
  -> Or Revert one file / Revert all: restore baseline
  -> Next `/changes` shows only new unconfirmed changes
```

Manual user edits inside the workspace also appear in the list. Documentation and UI must not claim "shows only AI changes"; describe it as "workspace changes since the last keep".

---

## 3. Core Data Model and Persistence

### 3.1 Terminology

- **Root**: normalized absolute directory path, usually coming from the session cwd.
- **Baseline**: the tracked file state collection for a root at initialization/last confirmation.
- **Change**: a difference between the current workspace and the baseline.
- **Blob**: raw file bytes addressed by content SHA-256.
- **Token**: state fingerprint used for conflict detection (see 3.6).

### 3.2 On-disk layout

```text
<agent_dir>/checkpoints/
  <session_id>/
    state.json
    blobs/
      <sha256[0..2]>/
        <sha256 full hex>
```

- `<agent_dir>` comes from existing `AppPaths.agent_dir` (default `~/.dipi`).
- `session_id` comes from the current `SessionManager.session_id` (already validated by `assert_valid_session_id`).
- On Unix, directories should use `0700` and files `0600` (consistent with `tui-state.json`/serve private files); permission failures must not block the main flow.
- Do not write checkpoint content into session JSONL.

### 3.3 Exact `state.json` format

```json
{
  "version": 1,
  "sessionId": "019...-uuid",
  "roots": [
    {
      "root": "/canonical/abs/project",
      "status": "ready",
      "error": null,
      "baseline": [
        {
          "path": "src/main.rs",
          "kind": "file",
          "hash": "64-char-lowercase-sha256-hex",
          "size": 12345,
          "executable": false
        },
        {
          "path": "link-to-shared",
          "kind": "symlink",
          "target": "../shared"
        }
      ]
    }
  ]
}
```

Requirements:

- `version` is fixed to `1`; if an unknown version or parse failure occurs, do not overwrite the original file; return a clear error/warning (fail closed) for the user to handle;
- `roots` sorted by the `root` string;
- `baseline` sorted by `path`; paths use `/` separators, are relative to root, and must reject absolute paths and `..`;
- `kind` is only `"file"` or `"symlink"`;
- File entries must include `hash`, `size`, and `executable`, and omit `target`;
- Symlink entries must include `target`, and omit `hash`/`size`/`executable`;
- `status` is only `"ready"` or `"unavailable"`; when unavailable, `error` holds an English reason and `baseline` is an empty array;
- State updates must use atomic "write temp file in same directory → rename over target"; reads/writes are serialized inside `WorkspaceCheckpoints` with a mutex so concurrent operations cannot corrupt state.

### 3.4 Blob storage

- Blobs store **baseline content only** (not unconfirmed current content); the filename is the lowercase SHA-256 hex digest.
- On write, reuse the target if it already exists (content-addressed dedup); otherwise write a temp file and rename.
- Verify SHA-256 matches the blob filename before restoring; on mismatch return an English error and do not overwrite the workspace file.
- Only store bytes for tracked files within the single-file size limit; symlinks store only the target string.
- On Keep, read current file bytes, compute the hash, write the blob, then update baseline and persist `state.json`.
- After initialization/Keep, unreferenced blobs may be pruned (only when no concurrent operation is active; first persist the updated baseline, then delete unreferenced blobs; if initialization fails, clean up blobs newly created by the failed attempt).

### 3.5 Scan rules, excluded directories, and limits

Use `walkdir::WalkDir` (existing dependency) to recurse over a root with `follow_links(false)`, sorting paths for deterministic results.

**Excluded directory names (at any depth, exact `file_name` match):**

```text
.git
.hg
.svn
node_modules
target
dist
build
out
.next
.nuxt
.cache
__pycache__
.venv
venv
```

Also:

- If `agent_dir` (normalized) lies inside a root, skip the entire `agent_dir` subtree during that root's scan (avoid scanning checkpoint data, sessions, etc.);
- Do not follow directory symbolic links; record file symlinks as `symlink` entries with their target string;
- Read/permission errors skip that file and are summarized in `warnings`; they do not fail the whole scan. Unreadable files are omitted from baseline;
- Ignore empty directories, sockets, FIFOs, and device files (anything that is not a regular file or symlink).

**Hardcoded limits (constants in the new module; do not add settings):**

```rust
const MAX_TRACKED_FILE_BYTES: u64 = 8 * 1024 * 1024;      // 8 MiB per file
const MAX_TRACKED_FILES: usize = 20_000;                   // files per root baseline
const MAX_TRACKED_TOTAL_BYTES: u64 = 512 * 1024 * 1024;    // bytes per root baseline
const MAX_DIFF_INPUT_BYTES: usize = 1024 * 1024;           // 1 MiB per diff side
const MAX_DIFF_OUTPUT_LINES: usize = 5_000;                // max diff output lines
```

Behavior:

- File > `MAX_TRACKED_FILE_BYTES`: skip and report the skipped count in `warnings`; not included in baseline/diff;
- Count or total bytes exceeding baseline limits: mark the root `status: "unavailable"` and save an English `error` (e.g. `Workspace too large to baseline: ...`); do not block the agent; subsequent `/changes` returns a warning;
- `unavailable` roots are not automatically retried by destructive operations; re-creating a baseline requires deleting the checkpoint directory or a future explicit reset (a future enhancement; this version only needs to return unavailable);
- Scans skip excluded directory names; they do not parse `.gitignore` (avoid hiding files the agent actually changed).

### 3.6 Tokens and conflict detection

Compute a stable token for each state:

```text
file exists:   file:<lowercase sha256 hex>
symlink:       symlink:<target>
absent:        absent
```

- `workspace_changes` returns `oldToken` / `newToken` for each change;
- `workspace_diff` also returns the current `newToken`;
- `workspace_keep` / `workspace_revert` accept `expectedToken`: the server recomputes the current token; if it differs, do not perform that file's mutation and put the conflict into `conflicts`;
- When `expectedToken` is omitted, no conflict check is performed (for `all` operations or future CLI use); `force: true` can bypass the single-file check (the TUI does not expose force by default; after a conflict the user must explicitly confirm);
- `all: true` operations do not accept `expectedToken` (return an argument validation error if both are supplied).

### 3.7 Root registration and cwd semantics

- Initial baseline root = normalized current cwd of the session.
- After `set_cwd(new_cwd)` succeeds, register the new root with the checkpoint manager:
  - If the new cwd equals a registered root, or lies inside a registered root, it is already covered; do not add a root;
  - If the new cwd is an ancestor of a registered root, add the ancestor root; when scanning the ancestor root, skip every nested registered child root subtree (each path belongs to the deepest registered root, avoiding duplicate changes/confirmation);
  - Otherwise add the root and create a baseline.
- Roots may be nested (a child root exists first, then a parent root is added); each path is owned by the deepest root, and a parent scan skips child-root directories and their entire subtrees.
- If the current cwd is not inside any registered root, register it before ensure/scan.
- Limitation: only changes inside registered roots are tracked; modifications written outside roots via absolute paths or `..` are not detected. Documentation/TUI must not claim global capture.

### 3.8 Baseline initialization timing

- At the start of `AgentSession::run_loop_with_prompt` (before the first assistant request/tool execution), call `ensure_current_root()` to create a baseline for the current cwd if it does not exist yet;
- After `AgentSession::set_cwd` succeeds, register the new root and create a baseline;
- `workspace_changes` / `workspace_diff` must also ensure the current root baseline exists on first call if it was not created earlier;
- Baseline initialization failures (limits/IO) must not fail prompt, cd, or tools; record the root as unavailable and a warning; RPC returns the warning for the UI to display;
- Content already in the workspace before initialization is baseline and is not shown as pending changes.

---

## 4. Agent / Core Integration Design

### 4.1 New module

Implement and re-export from `crates/dipi-core/src/workspace_checkpoints/` (may be split into mod.rs/store.rs/scan.rs/diff.rs or a single file; expose a unified API):

```rust
pub struct WorkspaceCheckpoints { /* agent_dir, session_id, state, mutex */ }

impl WorkspaceCheckpoints {
    pub fn new(agent_dir: PathBuf, session_id: String) -> Self;
    pub fn set_session_id(&mut self, session_id: String) -> Result<(), String>; // load matching state on session switch
    pub fn ensure_root(&mut self, root: &Path) -> Result<RootStatus, String>;
    pub fn list_changes(&mut self, current_cwd: &Path) -> Result<ChangesResponse, String>;
    pub fn diff(&mut self, root: &Path, rel_path: &str) -> Result<DiffResponse, String>;
    pub fn keep(&mut self, req: KeepRequest) -> Result<MutationResponse, String>;
    pub fn revert(&mut self, req: RevertRequest) -> Result<MutationResponse, String>;
}
```

Keep module functions synchronous pure filesystem operations; wrap them with `tokio::task::spawn_blocking` at async call sites to avoid blocking the Tokio runtime (especially initial full scans and diffs). Use a `std::sync::Mutex` inside `WorkspaceCheckpoints` to serialize state operations; do not call checkpoint I/O while holding the `AgentSession.session` lock.

Add to `dipi-core/Cargo.toml`:

```toml
sha2.workspace = true
```

### 4.2 `AgentSession` integration points

Modify `crates/dipi-core/src/agent.rs`:

1. Add a field to `AgentSession` (e.g. `workspace_checkpoints: StdMutex<WorkspaceCheckpoints>` or `Arc<StdMutex<...>>`), initialized in `AgentSession::new` with `paths.agent_dir` and the initial `session_id`;
2. Ensure the current cwd root at the start of `run_loop_with_prompt` (before all model/tool calls);
3. After `set_cwd` succeeds and updates cwd, ensure the new root (failure only records a warning; do not affect the cd result);
4. After `new_session` / `switch_session` succeeds and changes `session_id`, call `set_session_id(new_id)`; synchronize when `fork`/`clone_session` changes the current session id; the first ensure after the switch creates a baseline for the target session as needed;
5. Optionally expose thin async wrapper methods for `modes.rs` so the CLI does not access fields directly;
6. Concurrency protection: `workspace_keep` / `workspace_revert` return the English error `Cannot modify workspace changes while the agent is running` whenever `is_streaming()` or `is_compacting` is true; `workspace_changes` / `workspace_diff` are read-only and may scan at any time (during an agent run they show transient state).

### 4.3 Session deletion/lifecycle

- In `dipi-cli/src/server.rs`, the `delete_session` branch must call `dipi_core::workspace_checkpoints::remove_session_store(&agent_dir, &session_id)` to delete `<agent_dir>/checkpoints/<session_id>` after confirming deletion of the session file; handle every other session-deletion path the same way;
- `new_session` / `switch_session` must not delete the old session's checkpoint store (the old session file may still be resumed with `/resume`);
- `--no-session` (no persisted session): checkpoints still work using the current session id directory; clean up best-effort when the session is replaced/the process exits. If costly to implement, leaving the temporary directory in the MVP is acceptable, but tests must use a temporary `agent_dir`;
- Do not automatically clean up orphan checkpoint directories (avoid deleting data from resumable sessions); an explicit cleanup command may be added later.

---

## 5. RPC / Command Protocol

Add all commands in `crates/dipi-cli/src/modes.rs::dispatch_command`; they are then available in embedded, JSON/RPC, serve, and WebSocket modes. Return existing `response_error` format on invalid arguments.

### 5.1 `workspace_changes`

Request:

```json
{"type":"workspace_changes"}
```

Response `data`:

```json
{
  "roots": [
    {
      "root": "/canonical/abs/project",
      "status": "ready",
      "error": null,
      "changeCount": 1
    }
  ],
  "changes": [
    {
      "root": "/canonical/abs/project",
      "path": "src/main.rs",
      "absolutePath": "/canonical/abs/project/src/main.rs",
      "status": "modified",
      "binary": false,
      "oldToken": "file:<hex>",
      "newToken": "file:<hex>",
      "oldSize": 123,
      "newSize": 130
    }
  ],
  "warnings": []
}
```

- `status`: `added` | `modified` | `deleted` | `typeChanged`;
- `oldSize`/`newSize` are `null` for a missing side;
- `binary: true` still allows calling diff, which returns `binary: true` without a text line diff;
- Sort `changes` by `(root, path)`; `roots` contains all registered roots (including unavailable ones, with `changeCount: 0` or `null`); unavailable reasons go in `error` and/or `warnings`;
- This command must first call `ensure_root(current cwd)`; since the first interaction creates a baseline, workspace content already present becomes baseline and is not shown as pending.
- Paths in `changes` are relative to `root` with `/` separators.

### 5.2 `workspace_diff`

Request:

```json
{"type":"workspace_diff","root":"/canonical/abs/project","path":"src/main.rs"}
```

Response `data`:

```json
{
  "root": "/canonical/abs/project",
  "path": "src/main.rs",
  "status": "modified",
  "binary": false,
  "truncated": false,
  "oldToken": "file:<hex>",
  "newToken": "file:<hex>",
  "unifiedDiff": "--- a/src/main.rs\n+++ b/src/main.rs\n@@ -1,3 +1,4 @@\n ..."
}
```

- Path has no current change: return an English error (e.g. `No pending workspace change for src/main.rs`) so the client refreshes the list;
- Deleted/added files: use a `/dev/null` side and standard unified headers;
- Binary: `binary: true`, `unifiedDiff: ""`;
- Input exceeds `MAX_DIFF_INPUT_BYTES` or output exceeds `MAX_DIFF_OUTPUT_LINES`: `truncated: true`; return only the allowed header/summary without OOM or hanging;
- Reject path escapes.

### 5.3 `workspace_keep`

Single-file request:

```json
{
  "type":"workspace_keep",
  "root":"/canonical/abs/project",
  "path":"src/main.rs",
  "expectedToken":"file:<hex>"
}
```

All request:

```json
{"type":"workspace_keep","all":true}
{"type":"workspace_keep","root":"/canonical/abs/project","all":true}
```

Response `data`:

```json
{
  "kept": [{"root":"/canonical/abs/project","path":"src/main.rs"}],
  "conflicts": [
    {"root":"/canonical/abs/project","path":"src/main.rs","expected":"file:<old>","current":"file:<new>"}
  ],
  "failed": []
}
```

- Single file: requires `root` + `path`; `expectedToken` optional. After validating the current token, update baseline:
  - file: read current bytes, write blob (SHA-256), update baseline entry (`hash`/`size`/`executable`);
  - symlink: record target;
  - absent: remove the entry from baseline;
  - Do not write new blobs for unchanged other files (existing blobs may be reused);
- `all: true`: optional `root`; rebuild each ready root's baseline from the current scan (accept all current changes); `kept` returns the pending paths before the operation; do not accept `expectedToken` with `all`;
- Conflicts/failures must not modify the corresponding file baseline or disk; save `state.json` atomically only after success;
- `path` must be a relative path inside root and not a directory; absolute paths, `..`, or invalid roots return errors.

### 5.4 `workspace_revert`

Single-file request:

```json
{
  "type":"workspace_revert",
  "root":"/canonical/abs/project",
  "path":"src/main.rs",
  "expectedToken":"file:<hex>",
  "force": false
}
```

All request:

```json
{"type":"workspace_revert","all":true}
{"type":"workspace_revert","root":"/canonical/abs/project","all":true}
```

Response `data`:

```json
{
  "reverted": [{"root":"/canonical/abs/project","path":"src/main.rs"}],
  "conflicts": [],
  "failed": [
    {"root":"/canonical/abs/project","path":"old.txt","error":"..."}
  ]
}
```

Behavior:

- Choose action from current state vs baseline:
  - Not in baseline, exists currently → delete current file/symlink; use `remove_file` for files; leaving empty parent directories is acceptable;
  - In baseline, currently absent → restore file from blob (create parent dirs, write temp + atomic rename, set executable bit) or recreate symlink (Unix; on Windows if symlink creation fails, add to `failed`);
  - Both exist but differ → atomically overwrite/replace with baseline blob/target;
  - Different types → safely remove current entry, then restore baseline type;
- If `expectedToken` mismatches and `force != true` → do not modify the file; add conflict to `conflicts`;
- `all: true`: revert all current changes for every ready root (or the specified root) without expected tokens; collect per-file failures in `failed`; a single failure does not block other files;
- Do not use shell commands (`rm -rf`, etc.); use Rust file APIs only;
- Revert does not change baseline (restoring makes the file equal baseline); do not delete baseline blobs.

### 5.5 Argument and error conventions

- Missing argument/wrong type/unregistered `root`/invalid `path`/both `path` and `all` → `response_error` (English message);
- Business conflicts on single-file Keep/Revert are not protocol errors; return a successful response with a `conflicts` array so the TUI can show the conflict and refresh;
- All user-visible errors should be concise English; display paths with enough root/relative context to be unambiguous.

---

## 6. TUI Integration

### 6.1 Slash command and help

- Add to `builtin_commands()`:

```rust
("changes", "Review workspace changes since the last confirmation")
```

- Add `/changes` to `/help` text;
- Add a `"/changes"` branch in `handle_slash_command`: call RPC `workspace_changes`; if no changes, use an Info notification `No workspace changes`; if unavailable/warnings, use an Error notification; if changes exist, open the Changes modal;
- Do not add a new global keybinding; avoid conflicts with existing input/fold/scroll keys; enter only via `/changes`.

### 6.2 Changes modal (minimum acceptable implementation)

- Suggested modal state (names may vary with implementation):
  ```rust
  struct ChangesModal {
      roots: Vec<WorkspaceRootStatus>,
      changes: Vec<WorkspaceChange>,
      selected: usize,
      scroll: usize,
      diff: Option<WorkspaceDiffModal>,
      confirm: Option<ChangeConfirm>,
  }
  ```
- Render in the existing modal/overlay layer (follow `QuestionModal`/`DeleteConfirmModal` input priority and rendering), without reflowing the transcript or changing footer semantics; use the existing row-diff/clear paths and restore the screen correctly.
- List display:
  - Title `Workspace Changes`;
  - Each row has an English status marker/color: `A` Added (green-ish), `M` Modified (yellow/orange-ish), `D` Deleted (red `38;5;203`), `T` Type changed (orange `38;5;215`), followed by the file path;
  - When multiple roots exist, prefix/suffix root basename or absolute root to disambiguate;
  - Bottom English hint line: `Enter diff · k keep · r revert · K keep all · R revert all · Esc close`;
  - Support list scrolling (Up/Down; PgUp/PgDn optional) and optional mouse row clicks if reusing existing modal hit-testing.
- Keys (while modal active, prioritize over editor, do not write to editor):
  - `Esc`: close modal (if in diff, go back to the list first);
  - `Up`/`Down`: move selection; `Enter`: request `workspace_diff` and open Diff view;
  - `k`: call `workspace_keep` for the selected file (using the list's `newToken` as `expectedToken`);
    - Success: Info notification `Kept <path>`; request `workspace_changes` again and refresh the list; if no changes remain, show `No workspace changes` (close or keep empty modal; Esc still closes);
    - Conflict: Error notification `File changed since review; list refreshed` and auto-refresh;
  - `r`: open confirmation modal (default `Cancel`) `Revert <path> to last confirmed version?`; after confirm call `workspace_revert` (with `expectedToken`);
  - `K`: confirmation modal `Keep all N workspace changes?`; on confirm `workspace_keep {all:true}`;
  - `R`: confirmation modal `Revert all N workspace changes?`; on confirm `workspace_revert {all:true}`;
  - Confirmation modal supports Esc/`n`/Cancel default cancel, `y`/Enter confirm, following `DeleteConfirmModal` style.
- On successful Keep/Revert use existing Notification Center messages (success/info or error); do not use old header status text or overwrite footer status; do not show attachment-style notifications.
- While the agent is streaming/compacting, `workspace_keep`/`revert` return an error; show the Error notification `Cannot modify workspace changes while the agent is running` and do not mutate the local list.

### 6.3 Diff view

- Open a separate Diff overlay/modal from the Changes modal (do not add transcript entries or modify session JSONL):
  - Title `Diff <path>`;
  - `binary: true` shows `Binary file changed` (or an equivalent English notice);
  - `truncated: true` shows `Diff truncated`;
  - Color text lines by type: `+` additions green (`38;5;114` family), `-` deletions red (`38;5;203` family), `@@` hunk headers cyan, context in readable default color; do not rewrite diff line content;
  - Support Up/Down and PgUp/PgDn scrolling; `Esc` returns to the Changes list;
  - Use existing display-width wrapping for wide/CJK characters; no overflow or row-diff breakage;
  - Render only the visible range for large diffs; keep cache/row-diff performance.
- If the Diff request finds the file changed/no longer changed: return to the list and refresh `workspace_changes` with an Error/Info notification.

### 6.4 Existing TUI constraints

- All new UI text must be English;
- Do not add persistent header/footer status; do not change input footer fields, scanner animation, or Notification Center visual rules;
- While a modal is active, input/mouse events must not leak to the editor; release input after close;
- Do not change existing folding/selection copy/click cursor/scrollbar behavior; existing TUI tests must keep passing.

---

## 7. Diff Algorithm and Content Handling

- Text detection: read bytes; if they contain NUL or are not valid UTF-8, mark `binary: true` (no text diff); otherwise treat as UTF-8 text.
- Split lines preserving line-ending information so differences in trailing newline are represented; emit standard unified diff:
  ```text
  --- a/<path>
  +++ b/<path>
  @@ -old_start,old_count +new_start,new_count @@
   context
  -removed
  +added
  ```
  For added files the old side is `/dev/null`; for deleted files the new side is `/dev/null`.
- Use a line-based diff algorithm (Myers O((N+M)D) or an area-limited LCS); never use unbounded O(N*M) time/memory. Use 3 context lines.
- Check `MAX_DIFF_INPUT_BYTES` first; when exceeded return `truncated: true` without a detailed diff; when output lines exceed `MAX_DIFF_OUTPUT_LINES`, truncate and set `truncated: true`.
- Binary/huge files can still be Keep/Revert (restored via blobs); only their diff is unreadable/truncated.
- Keep diff logic in `dipi-core` as a pure, unit-testable function (inputs: old/new bytes and path; output: unified structure).

---

## 8. Path Security and Consistency Requirements

1. `path` must be relative to root: reject empty paths, absolute paths, any `..` component, and NUL; after joining, verify the normalized/canonical result remains inside root (guard against symlink parent escapes).
2. Use `symlink_metadata` during scan/read to determine real type; never follow directory symlinks (prevents cycles and escapes).
3. When restoring baseline:
   - Create parent directories only inside root;
   - Write a temp file + rename over target (be aware of Windows rename-over-existing semantics; fall back to safe delete+rename if needed; on failure return an error and do not leave a half-written target);
   - Preserve executable bit (Unix check/set `0o111`; ignore on Windows);
   - If symlink restoration fails (permissions, etc.), record it in `failed` without crashing.
4. Blob paths must contain only valid 64-char hex names; reject invalid hash paths from state.
5. Never execute shell commands for Keep/Revert deletion/moves; use `std::fs`/`tokio::fs` only.
6. If a file changes externally after scanning, single-file operations must enforce `expectedToken` or `force` rules to avoid overwriting unconfirmed user changes.
7. Scan failures/unreadable files must never crash the agent or fail the whole session; errors go to `warnings`/`unavailable`/`failed`.

---

## 9. Suggested Implementation Order and File List

1. **`crates/dipi-core/src/workspace_checkpoints.rs` (or module directory)**
   - Data model (`FileEntry`, `RootState`, `WorkspaceChange`, `WorkspaceDiff`, `Token`);
   - Path validation, exclude directories, scanner, SHA-256 + blob store, atomic state read/write;
   - Diff generation (may be split into `diff.rs`);
   - Keep/Revert/conflict logic;
   - Full unit tests.
2. **`crates/dipi-core/Cargo.toml`**: add `sha2.workspace = true`; re-export module from `lib.rs`.
3. **`crates/dipi-core/src/agent.rs`**
   - Initialize/hold `WorkspaceCheckpoints`;
   - Ensure root at `run_loop_with_prompt`;
   - Register root in `set_cwd`;
   - Sync session id on `new_session`/`switch_session`/fork/clone;
   - Provide RPC call methods and concurrency checks.
4. **`crates/dipi-cli/src/modes.rs`**
   - Add the four commands and argument validation/JSON responses to `dispatch_command`;
   - Ensure embedded and serve share the same implementation (do not duplicate in server unless needed for permissions/special handling).
5. **`crates/dipi-cli/src/server.rs`**
   - Remove the corresponding checkpoint store in `delete_session` (extract a shared cleanup helper).
6. **`crates/dipi-cli/src/tui.rs`**
   - `/changes` slash command + autocomplete + help;
   - Changes modal, Diff modal, confirmation modal, notifications, refresh logic;
   - New modal render/hit-test/key priority and unit tests.
7. **Tests and documentation**
   - Add core unit tests, CLI integration tests, TUI unit tests/PTY smoke tests (if UI changes);
   - Sync `README.md`, `AGENTS.md`, `DECISIONS.md`, `PROGRESS.md`, `SUMMARY.md`, `TODO.md`;
   - Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets`, `cargo test --workspace -- --skip load_pi_fixture_session`;
   - Build release with `cargo build --release --target x86_64-unknown-linux-musl` and deploy `~/.me/bin/dipi`.

---

## 10. Test Plan (must cover)

### 10.1 `dipi-core` unit tests

1. Initialize baseline + scan with no changes → `changes.is_empty()`;
2. Modify a text file → Modified, diff contains `-old` / `+new`;
3. Add a file → Added, baseline side is `/dev/null`; Revert deletes it;
4. Delete a file → Deleted; Revert restores original content/executable bit from blob;
5. Modify a binary file → `binary: true`, no text diff; Revert restores bytes;
6. Add/modify/delete symlink (Unix-gated test) → TypeChanged/correct tokens/restore;
7. Directory → file / file → directory type changes → `typeChanged`;
8. Keep one file advances its baseline while others stay pending; Keep all clears changes;
9. Revert one/all restores baseline; baseline blobs remain; force/`expectedToken` conflict path does not overwrite;
10. Reconstruct manager after persisting `state.json` → pending/baseline still correct;
11. Path escapes (absolute path, `..`, symlink parent) are rejected;
12. Ignored directories (`.git`, `node_modules`, `target`, etc.) do not enter baseline/changes;
13. Per-file and total size limits mark root `unavailable` with a clear error and no panic;
14. Session id switching isolates state (session A does not affect B);
15. Diff input/output truncation; file without trailing newline; CJK content line diff does not panic;
16. Missing/corrupt blob makes Revert return an error and leave the current file untouched.

### 10.2 `dipi-cli` integration tests (mock LLM, temp dirs/agent_dir)

Extend the existing mock LLM harness to cover at least:

1. Send a prompt where the model runs `write` to create/modify a file → RPC `workspace_changes` sees it → `workspace_diff` is correct → `workspace_keep` clears it;
2. Have the model run `bash` (e.g. shell redirection/`sed`/script) modifying a file → workspace-level scan detects it (proves it does not depend on write/edit tool interception);
3. Mixed add + delete changes → `workspace_revert {all:true}` restores everything;
4. Create pending changes, restart/reopen the same session file → changes still present;
5. Modify a file externally after listing → Revert with stale `expectedToken` returns a conflict and does not change the file;
6. Calling `workspace_revert` while streaming returns the explicit error; succeeds when idle;
7. Session switch/new isolates checkpoints; `delete_session` cleans the directory;
8. `workspace_changes` with large files/unreadable paths emits warnings without interrupting the agent.

### 10.3 TUI / UI tests

- Unit tests: `/changes` parsing, modal open/close, list selection, Keep/Revert response refresh, Esc priority, no-change/error notifications;
- Render tests: Changes modal row content/colors/width/CJK path truncation without overflow; Diff modal scrolling and row-diff cache do not break;
- If PTY interactions change, add smoke tests: `/changes` display, `Enter` diff, `k` Keep, `r` confirmation Revert; all existing TUI 87+ unit tests and 26 integration tests must keep passing (skip `load_pi_fixture_session`).

---

## 11. Definition of Done

- `/changes` shows all tracked workspace changes since the last confirmation (including `bash` side effects);
- Users can view diff per file/all, Keep, and Revert;
- After Revert, disk contents match baseline bytes (text/binary/deleted/added/symlink to the extent supported by the OS);
- After Keep, the file is no longer pending and other files remain; the next `/changes` diff starts from the new baseline;
- Changes survive process restart/reconnect/session resume and can still be reviewed/confirmed/reverted;
- Concurrency/conflicts never silently overwrite new user edits;
- Agent execution, session JSONL, compaction, retry, and existing TUI/tool behavior are unaffected;
- `cargo fmt`, clippy, and tests pass; release musl binary is built and deployed; the five docs are synced; one commit describes the Workspace Checkpoints feature and verification results.

---

## 12. Future Extensions (out of scope for this implementation)

- Linux overlayfs/btrfs/APFS clone/ReFS CoW workspace backends;
- Linux namespace/Landlock/seccomp or VM security sandboxes;
- Multiple checkpoint history and undoing a confirmed Keep;
- Real-time events for remote/frontend clients (currently queried by RPC only);
- Full-disk/out-of-root path tracking and watcher/inotify auto-refresh;
- Automatic separation/attribution of user/external modifications (AI-only attribution);
- Optimizing large-repository snapshots with external Git/shadow Git.
