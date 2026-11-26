# DanteTL direct-integration patch (artifact-level)

The mdrv-ds chords `mdrv:dantetl-overlay` and `mdrv:dantetl-capture`
send `overlay` / `capture` over the named pipe `\\.\pipe\dantetl-commands`.
DanteTL (packaged PySide6 app) learns to listen on that pipe via a small
patch to the *installed artifact* — no synthetic keyboard input involved.

## What the patch is

1. **`ui/commands_windows.py`** (kept in this directory) — a `CommandServer`
   QObject: worker thread creating a message-mode inbound pipe, one
   command per connection, emitting `command(str)` on the Qt thread.
   Also exposes `send_command(message)` for tests.
2. **`bootstrap.py`** — three insertions:
   - import: `from dantetl.ui.commands_windows import CommandServer`
   - after `window.show()`:
     ```python
     commands = CommandServer()
     commands.command.connect(window.remote_command)
     commands.start()
     ```
   - teardown, before `hotkey_events.close()`: `commands.stop()`
3. **`ui/main_window.py`** — one method after `_hotkey_activated`, mapping
   the command onto the same guarded path the shortcuts use:
   ```python
   def remote_command(self, name: str) -> None:
       """Named-pipe commands take the same guarded path as shortcuts."""
       action = {"overlay": HotkeyAction.OVERLAY, "capture": HotkeyAction.CAPTURE}.get(name)
       if action:
           self._hotkey_activated(action)
   ```

Commands: `overlay` (show/hide overlay), `capture` (start/stop capture),
`shutdown` (server stop).

## Where to apply

The installed app lives under
`%LOCALAPPDATA%\DanteTL\.applications\<hash>-<hash>\dantetl\`
(plain `.py` sources, no integrity checks). Patch those files, then
restart DanteTL. The running instance's pipe can be tested with:
`cargo run --release --example dtl_probe -- overlay`.

A DanteTL update/reinstall replaces the sources and removes the patch —
re-copy `commands_windows.py` into `ui\` and re-apply the two file edits.
