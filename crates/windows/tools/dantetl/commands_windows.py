r"""Local named-pipe commands routed into Qt.

A gamepad daemon connects to ``\\.\pipe\dantetl-commands`` and writes one
short command ("overlay" or "capture") per connection; each triggers the
same guarded action as the matching global shortcut. The pipe is local to
this machine and carries no secrets.
"""

import ctypes
import threading
from ctypes import wintypes

from PySide6.QtCore import QObject, Signal

PIPE_NAME = r"\\.\pipe\dantetl-commands"
COMMANDS = frozenset({"overlay", "capture"})

_ACCESS_INBOUND = 0x0001
_MODE_MESSAGE = 0x0004 | 0x0002
_UNLIMITED_INSTANCES = 0xFF
_PIPE_CONNECTED = 535  # ERROR_PIPE_CONNECTED: client connected first.
_INVALID_HANDLE = wintypes.HANDLE(-1).value
_GENERIC_WRITE = 0x40000000
_OPEN_EXISTING = 3

_kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
_kernel32.CreateNamedPipeW.restype = wintypes.HANDLE
_kernel32.CreateNamedPipeW.argtypes = (
    wintypes.LPCWSTR,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.LPVOID,
)
_kernel32.ConnectNamedPipe.argtypes = (wintypes.HANDLE, wintypes.LPVOID)
_kernel32.ReadFile.argtypes = (
    wintypes.HANDLE,
    wintypes.LPVOID,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
    wintypes.LPVOID,
)
_kernel32.DisconnectNamedPipe.argtypes = (wintypes.HANDLE,)
_kernel32.CloseHandle.argtypes = (wintypes.HANDLE,)
_kernel32.CreateFileW.restype = wintypes.HANDLE
_kernel32.CreateFileW.argtypes = (
    wintypes.LPCWSTR,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.LPVOID,
    wintypes.DWORD,
    wintypes.DWORD,
    wintypes.HANDLE,
)
_kernel32.WriteFile.argtypes = (
    wintypes.HANDLE,
    wintypes.LPCVOID,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
    wintypes.LPVOID,
)


def send_command(message: str) -> None:
    """Write one command as a client; raises OSError when nobody listens."""
    handle = _kernel32.CreateFileW(PIPE_NAME, _GENERIC_WRITE, 0, None, _OPEN_EXISTING, 0, None)
    if handle == _INVALID_HANDLE:
        raise OSError(ctypes.get_last_error(), "command pipe is not available")
    payload = f"{message}\n".encode()
    written = wintypes.DWORD()
    try:
        if not _kernel32.WriteFile(handle, payload, len(payload), ctypes.byref(written), None):
            raise OSError(ctypes.get_last_error())
    finally:
        _kernel32.CloseHandle(handle)


class CommandServer(QObject):
    """Emits one command per client connection from a worker thread."""

    command = Signal(str)

    def __init__(self) -> None:
        super().__init__()
        self._stopping = threading.Event()
        self._thread: threading.Thread | None = None

    def start(self) -> None:
        self._thread = threading.Thread(target=self._serve, name="dantetl-commands", daemon=True)
        self._thread.start()

    def stop(self) -> None:
        if self._thread is None:
            return
        self._stopping.set()
        try:
            send_command("shutdown")
        except OSError:
            pass
        self._thread.join(timeout=2)
        self._thread = None

    def _serve(self) -> None:
        while not self._stopping.is_set():
            pipe = _kernel32.CreateNamedPipeW(
                PIPE_NAME,
                _ACCESS_INBOUND,
                _MODE_MESSAGE,
                _UNLIMITED_INSTANCES,
                256,
                256,
                0,
                None,
            )
            if pipe == _INVALID_HANDLE:
                self._stopping.wait(1.0)  # Another process owns the name; retry.
                continue
            connected = _kernel32.ConnectNamedPipe(pipe, None)
            if not connected and ctypes.get_last_error() != _PIPE_CONNECTED:
                _kernel32.CloseHandle(pipe)
                self._stopping.wait(0.2)
                continue
            message = self._read(pipe)
            _kernel32.DisconnectNamedPipe(pipe)
            _kernel32.CloseHandle(pipe)
            if message == "shutdown" or self._stopping.is_set():
                break
            if message in COMMANDS:
                self.command.emit(message)

    def _read(self, pipe) -> str:
        buffer = ctypes.create_string_buffer(64)
        read = wintypes.DWORD()
        if not _kernel32.ReadFile(pipe, buffer, 64, ctypes.byref(read), None):
            return ""
        return buffer.raw[: read.value].decode("utf-8", "ignore").strip()
