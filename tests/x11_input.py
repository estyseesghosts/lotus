"""Minimal X11 keyboard input for the Linux acceptance tests.

Uses libX11 and libXtst through ctypes: find a top-level window by title, focus
it, and synthesize a chord. No extra Python packages and no xdotool.
"""
import ctypes
import ctypes.util
import time

X11 = ctypes.CDLL(ctypes.util.find_library("X11") or "libX11.so.6")
XTST = ctypes.CDLL(ctypes.util.find_library("Xtst") or "libXtst.so.6")

Window = ctypes.c_ulong
KeySym = ctypes.c_ulong

X11.XOpenDisplay.restype = ctypes.c_void_p
X11.XOpenDisplay.argtypes = [ctypes.c_char_p]
X11.XDefaultRootWindow.restype = Window
X11.XDefaultRootWindow.argtypes = [ctypes.c_void_p]
X11.XQueryTree.restype = ctypes.c_int
X11.XQueryTree.argtypes = [ctypes.c_void_p, Window, ctypes.POINTER(Window),
                           ctypes.POINTER(Window), ctypes.POINTER(ctypes.POINTER(Window)),
                           ctypes.POINTER(ctypes.c_uint)]
X11.XFetchName.restype = ctypes.c_int
X11.XFetchName.argtypes = [ctypes.c_void_p, Window, ctypes.POINTER(ctypes.c_char_p)]
X11.XFree.argtypes = [ctypes.c_void_p]
X11.XSetInputFocus.argtypes = [ctypes.c_void_p, Window, ctypes.c_int, ctypes.c_ulong]
X11.XGetInputFocus.restype = ctypes.c_int
X11.XGetInputFocus.argtypes = [ctypes.c_void_p, ctypes.POINTER(Window), ctypes.POINTER(ctypes.c_int)]
X11.XRaiseWindow.argtypes = [ctypes.c_void_p, Window]
X11.XKeysymToKeycode.restype = ctypes.c_ubyte
X11.XKeysymToKeycode.argtypes = [ctypes.c_void_p, KeySym]
X11.XFlush.argtypes = [ctypes.c_void_p]
X11.XInternAtom.restype = ctypes.c_ulong
X11.XInternAtom.argtypes = [ctypes.c_void_p, ctypes.c_char_p, ctypes.c_int]
X11.XSendEvent.restype = ctypes.c_int
X11.XSendEvent.argtypes = [ctypes.c_void_p, Window, ctypes.c_int, ctypes.c_long,
                           ctypes.c_void_p]
X11.XCreateSimpleWindow.restype = Window
X11.XCreateSimpleWindow.argtypes = [ctypes.c_void_p, Window, ctypes.c_int, ctypes.c_int,
                                    ctypes.c_uint, ctypes.c_uint, ctypes.c_uint,
                                    ctypes.c_ulong, ctypes.c_ulong]
X11.XSelectInput.argtypes = [ctypes.c_void_p, Window, ctypes.c_long]
X11.XMapWindow.argtypes = [ctypes.c_void_p, Window]
X11.XDestroyWindow.argtypes = [ctypes.c_void_p, Window]
X11.XGrabKeyboard.restype = ctypes.c_int
X11.XGrabKeyboard.argtypes = [ctypes.c_void_p, Window, ctypes.c_int, ctypes.c_int,
                              ctypes.c_int, ctypes.c_ulong]
X11.XUngrabKeyboard.argtypes = [ctypes.c_void_p, ctypes.c_ulong]
X11.XPending.restype = ctypes.c_int
X11.XPending.argtypes = [ctypes.c_void_p]
X11.XNextEvent.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
XTST.XTestFakeKeyEvent.argtypes = [ctypes.c_void_p, ctypes.c_uint, ctypes.c_int, ctypes.c_ulong]

CONTROL_L = 0xFFE3
SHIFT_L = 0xFFE1


class ClientMessage(ctypes.Structure):
    """`XClientMessageEvent`; the union variant of `XEvent` we send."""
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("window", Window),
        ("message_type", ctypes.c_ulong),
        ("format", ctypes.c_int),
        ("data", ctypes.c_long * 5),
    ]


class KeyEvent(ctypes.Structure):
    """`XKeyEvent`, used for XSendEvent when XTest injection is unavailable."""
    _fields_ = [
        ("type", ctypes.c_int),
        ("serial", ctypes.c_ulong),
        ("send_event", ctypes.c_int),
        ("display", ctypes.c_void_p),
        ("window", Window),
        ("root", Window),
        ("subwindow", Window),
        ("time", ctypes.c_ulong),
        ("x", ctypes.c_int),
        ("y", ctypes.c_int),
        ("x_root", ctypes.c_int),
        ("y_root", ctypes.c_int),
        ("state", ctypes.c_uint),
        ("keycode", ctypes.c_uint),
        ("same_screen", ctypes.c_int),
    ]


class Event(ctypes.Union):
    _fields_ = [("client", ClientMessage), ("key", KeyEvent), ("pad", ctypes.c_long * 24)]


MODIFIER_MASKS = {
    0xFFE1: 1,   # Shift_L
    0xFFE2: 1,   # Shift_R
    0xFFE3: 4,   # Control_L
    0xFFE4: 4,   # Control_R
    0xFFE7: 8,   # Meta_L
    0xFFE8: 8,   # Meta_R
    0xFFE9: 8,   # Alt_L
    0xFFEA: 8,   # Alt_R
    0xFFEB: 64,  # Super_L
    0xFFEC: 64,  # Super_R
}


class Display:
    def __init__(self):
        self.display = X11.XOpenDisplay(None)
        if not self.display:
            raise RuntimeError("cannot open the X display")
        self.root = X11.XDefaultRootWindow(self.display)
        self._xtest = None

    def windows(self):
        root, parent = Window(), Window()
        children = ctypes.POINTER(Window)()
        count = ctypes.c_uint()
        if not X11.XQueryTree(self.display, self.root, ctypes.byref(root),
                              ctypes.byref(parent), ctypes.byref(children), ctypes.byref(count)):
            return []
        try:
            return [children[index] for index in range(count.value)]
        finally:
            if children:
                X11.XFree(children)

    def titled(self, title):
        """Every top-level window whose WM_NAME is exactly `title`."""
        matches = []
        for window in self.windows():
            name = ctypes.c_char_p()
            if X11.XFetchName(self.display, window, ctypes.byref(name)) and name.value:
                if name.value.decode("utf-8", "replace") == title:
                    matches.append(window)
                X11.XFree(name)
        return matches

    def find(self, title, timeout=10.0):
        deadline = time.monotonic() + timeout
        while time.monotonic() < deadline:
            matches = self.titled(title)
            if matches:
                return matches[0]
            time.sleep(0.05)
        return None

    def focus(self, window, timeout=2.0):
        """Make `window` the input focus and wait until the server agrees."""
        deadline = time.monotonic() + timeout
        focused = Window()
        revert = ctypes.c_int()
        while True:
            X11.XRaiseWindow(self.display, window)
            X11.XSetInputFocus(self.display, window, 1, 0)  # RevertToPointerRoot
            X11.XFlush(self.display)
            X11.XGetInputFocus(self.display, ctypes.byref(focused), ctypes.byref(revert))
            if focused.value == window:
                time.sleep(0.1)  # let the toolkit process FocusIn before the chord
                return
            if time.monotonic() > deadline:
                raise AssertionError(
                    f"XSetInputFocus left focus on {focused.value:#x}, not {window:#x}")
            time.sleep(0.05)

    def key(self, keysym, pressed):
        code = X11.XKeysymToKeycode(self.display, KeySym(keysym))
        XTST.XTestFakeKeyEvent(self.display, code, 1 if pressed else 0, 0)
        X11.XFlush(self.display)

    def chord(self, *keysyms):
        for keysym in keysyms:
            self.key(keysym, True)
        for keysym in reversed(keysyms):
            self.key(keysym, False)

    def xtest_delivers(self):
        """Probe XTest on a private window; some XWayland sessions drop it.

        The result is cached. A grabbed, selected window receives an injected
        key if the server still routes XTest events.
        """
        if self._xtest is not None:
            return self._xtest
        window = X11.XCreateSimpleWindow(self.display, self.root, 0, 0, 1, 1, 0, 0, 0)
        try:
            X11.XSelectInput(self.display, window, 1)  # KeyPressMask
            X11.XMapWindow(self.display, window)
            X11.XFlush(self.display)
            if X11.XGrabKeyboard(self.display, window, 0, 1, 1, 0) != 0:
                self._xtest = False
                return False
            self.key(ord("a"), True)
            self.key(ord("a"), False)
            time.sleep(0.2)
            self._xtest = X11.XPending(self.display) > 0
            event = Event()
            while X11.XPending(self.display):
                X11.XNextEvent(self.display, ctypes.byref(event))
            return self._xtest
        finally:
            X11.XUngrabKeyboard(self.display, 0)
            X11.XDestroyWindow(self.display, window)
            X11.XFlush(self.display)

    def send_event_chord(self, window, *keysyms):
        """Deliver the chord as a `KeyPress`/`KeyRelease` XSendEvent.

        `state` carries the modifier mask, matching what a toolkit reads from a
        real XTest or hardware event.
        """
        state = 0
        key = None
        for keysym in keysyms:
            mask = MODIFIER_MASKS.get(keysym)
            if mask is None:
                key = keysym
            else:
                state |= mask
        if key is None:
            raise ValueError("chord has no non-modifier key")
        keycode = X11.XKeysymToKeycode(self.display, KeySym(key))
        for kind in (2, 3):  # KeyPress, KeyRelease
            event = Event()
            event.key.type = kind
            event.key.send_event = 1
            event.key.display = self.display
            event.key.window = window
            event.key.root = self.root
            event.key.state = state
            event.key.keycode = keycode
            event.key.same_screen = 1
            if not X11.XSendEvent(self.display, window, 0, 0, ctypes.byref(event)):
                raise AssertionError(f"XSendEvent refused the chord at {window:#x}")
            X11.XFlush(self.display)
            time.sleep(0.03)

    def press(self, window, *keysyms):
        """Send a chord through XTest, or XSendEvent when XTest is not routed."""
        if self.xtest_delivers():
            self.focus(window)
            self.chord(*keysyms)
            return "xtest"
        self.send_event_chord(window, *keysyms)
        return "XSendEvent"

    def close(self, window):
        """Deliver the window manager's close request (WM_DELETE_WINDOW)."""
        event = Event()
        event.client.type = 33  # ClientMessage
        event.client.send_event = 1
        event.client.display = self.display
        event.client.window = window
        event.client.message_type = X11.XInternAtom(self.display, b"WM_PROTOCOLS", 0)
        event.client.format = 32
        event.client.data[0] = X11.XInternAtom(self.display, b"WM_DELETE_WINDOW", 0)
        if not X11.XSendEvent(self.display, window, 0, 0, ctypes.byref(event)):
            raise AssertionError("XSendEvent refused the close request")
        X11.XFlush(self.display)


def send(title, *keysyms, timeout=10.0):
    display = Display()
    window = display.find(title, timeout)
    if window is None:
        raise AssertionError(f"no window titled {title!r}")
    display.focus(window)
    display.chord(*keysyms)
    return window
