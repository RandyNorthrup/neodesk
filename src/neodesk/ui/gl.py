"""The few OpenGL ES 3 calls NeoDesk's GPU-drawn widgets need, through libglvnd's ``libGLESv2``.

Gtk.GLArea makes its context current before emitting ``realize``, ``render`` and ``unrealize``; these functions
are only valid inside those handlers. libglvnd dispatches each call to the driver behind the current context.
"""

import ctypes
from collections.abc import Callable, Sequence
from typing import Any

LIBRARY = "libGLESv2.so.2"  # libglvnd; every Mesa or vendor driver on Arch provides it
VERTEX_SHADER, FRAGMENT_SHADER = 0x8B31, 0x8B30
COMPILE_STATUS, LINK_STATUS, INFO_LOG_LENGTH = 0x8B81, 0x8B82, 0x8B84
TRIANGLES, BLEND, VIEWPORT = 0x0004, 0x0BE2, 0x0BA2
VIEWPORT_FIELDS = 4  # x, y, width, height

_uint, _int, _float, _char_p = ctypes.c_uint, ctypes.c_int, ctypes.c_float, ctypes.c_char_p
_SIGNATURES: dict[str, tuple[type | None, list[type]]] = {
    "glCreateShader": (_uint, [_uint]),
    "glShaderSource": (None, [_uint, _int, ctypes.POINTER(_char_p), ctypes.POINTER(_int)]),
    "glCompileShader": (None, [_uint]),
    "glGetShaderiv": (None, [_uint, _uint, ctypes.POINTER(_int)]),
    "glGetShaderInfoLog": (None, [_uint, _int, ctypes.POINTER(_int), _char_p]),
    "glDeleteShader": (None, [_uint]),
    "glCreateProgram": (_uint, []),
    "glAttachShader": (None, [_uint, _uint]),
    "glLinkProgram": (None, [_uint]),
    "glGetProgramiv": (None, [_uint, _uint, ctypes.POINTER(_int)]),
    "glGetProgramInfoLog": (None, [_uint, _int, ctypes.POINTER(_int), _char_p]),
    "glDeleteProgram": (None, [_uint]),
    "glUseProgram": (None, [_uint]),
    "glGetUniformLocation": (_int, [_uint, _char_p]),
    "glUniform1f": (None, [_int, _float]),
    "glUniform2f": (None, [_int, _float, _float]),
    "glUniform3f": (None, [_int, _float, _float, _float]),
    "glUniform1fv": (None, [_int, _int, ctypes.POINTER(_float)]),
    "glUniform4fv": (None, [_int, _int, ctypes.POINTER(_float)]),
    "glGenVertexArrays": (None, [_int, ctypes.POINTER(_uint)]),
    "glBindVertexArray": (None, [_uint]),
    "glDeleteVertexArrays": (None, [_int, ctypes.POINTER(_uint)]),
    "glDisable": (None, [_uint]),
    "glGetIntegerv": (None, [_uint, ctypes.POINTER(_int)]),
    "glDrawArrays": (None, [_uint, _int, _int]),
}


class GlError(RuntimeError):
    """A shader did not compile or link (the message has the driver's log)."""


def _load() -> ctypes.CDLL:
    lib = ctypes.CDLL(LIBRARY)
    for name, (result, arguments) in _SIGNATURES.items():
        function = getattr(lib, name)
        function.restype, function.argtypes = result, arguments
    return lib


gl = _load()


def _log(query: Callable[..., Any], get: Callable[..., Any], handle: int) -> str:
    """A shader's or program's info log (``query`` is glGet*iv, ``get`` glGet*InfoLog)."""
    length = _int()
    query(handle, INFO_LOG_LENGTH, length)
    text = ctypes.create_string_buffer(max(length.value, 1))
    get(handle, len(text), None, text)
    return text.value.decode(errors="replace")


def _shader(kind: int, source: str) -> int:
    shader = gl.glCreateShader(kind)
    text = _char_p(source.encode())
    gl.glShaderSource(shader, 1, ctypes.byref(text), None)
    gl.glCompileShader(shader)
    ok = _int()
    gl.glGetShaderiv(shader, COMPILE_STATUS, ok)
    if not ok.value:
        log = _log(gl.glGetShaderiv, gl.glGetShaderInfoLog, shader)
        gl.glDeleteShader(shader)
        raise GlError(log)
    return int(shader)


def program(vertex: str, fragment: str) -> int:
    """A linked program from GLSL ES sources; raises GlError with the driver's log."""
    shaders = [_shader(VERTEX_SHADER, vertex), _shader(FRAGMENT_SHADER, fragment)]
    linked = gl.glCreateProgram()
    for shader in shaders:
        gl.glAttachShader(linked, shader)
    gl.glLinkProgram(linked)
    for shader in shaders:
        gl.glDeleteShader(shader)  # freed with the program
    ok = _int()
    gl.glGetProgramiv(linked, LINK_STATUS, ok)
    if not ok.value:
        log = _log(gl.glGetProgramiv, gl.glGetProgramInfoLog, linked)
        gl.glDeleteProgram(linked)
        raise GlError(log)
    return int(linked)


def vertex_array() -> int:
    """An empty vertex array (GLSL ES 3 shaders can draw from ``gl_VertexID`` alone)."""
    handle = _uint()
    gl.glGenVertexArrays(1, handle)
    return handle.value


def delete_vertex_array(handle: int) -> None:
    """Free a vertex array from ``vertex_array``."""
    gl.glDeleteVertexArrays(1, _uint(handle))


def viewport_size() -> tuple[int, int]:
    """The framebuffer size in device pixels (GLArea sets the viewport to it before ``render``)."""
    fields = (_int * VIEWPORT_FIELDS)()
    gl.glGetIntegerv(VIEWPORT, fields)
    return fields[2], fields[3]


def floats(values: Sequence[float]) -> ctypes.Array[ctypes.c_float]:
    """A C float array for the ``glUniform*fv`` calls."""
    return (_float * len(values))(*values)
