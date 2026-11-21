"""Arithmetic typed into the launcher: 2*(3+4), 2^10, sqrt(2), 15% → 0.15.

The expression is parsed into a Python AST and only numbers, + - * / // % **, unary signs, the constants pi and
e and a few one-argument functions are evaluated; anything else (names, attributes, calls to other functions) is
not arithmetic and returns None. Exponents are capped so 9**9**9 cannot hang the launcher, and so is the size of a
power's whole-number result: ((9^999)^999)^999 has small exponents but a result of billions of digits, and computing
it hung the warm host.
"""

import ast
import math
import operator
from collections.abc import Callable

MAX_EXPONENT = 1000
MAX_POWER_BITS = 1 << 16  # a power with a larger result is not arithmetic (nothing that large can be shown)
MAX_INTEGER_DIGITS = 15
SIGNIFICANT_DIGITS = 10
MAX_LENGTH = 200

_BINARY: dict[type[ast.operator], Callable[[float, float], float]] = {
    ast.Add: operator.add,
    ast.Sub: operator.sub,
    ast.Mult: operator.mul,
    ast.Div: operator.truediv,
    ast.FloorDiv: operator.floordiv,
    ast.Mod: operator.mod,
    ast.Pow: operator.pow,
}
_UNARY: dict[type[ast.unaryop], Callable[[float], float]] = {ast.USub: operator.neg, ast.UAdd: operator.pos}
FUNCTIONS: dict[str, Callable[[float], float]] = {
    "sqrt": math.sqrt,
    "sin": math.sin,
    "cos": math.cos,
    "tan": math.tan,
    "log": math.log10,
    "ln": math.log,
    "abs": abs,
    "round": round,
    "floor": math.floor,
    "ceil": math.ceil,
}
CONSTANTS = {"pi": math.pi, "e": math.e}
_ALLOWED_CHARS = frozenset("0123456789.+-*/%() _" + "".join(FUNCTIONS) + "".join(CONSTANTS))


class _NotArithmeticError(ValueError):
    pass


def _evaluate(node: ast.AST) -> int | float:
    match node:
        case ast.Expression(body=body):
            return _evaluate(body)
        case ast.Constant(value=bool()):
            raise _NotArithmeticError
        case ast.Constant(value=int() | float() as value):
            return value
        case ast.BinOp(left=left, op=op, right=right) if type(op) in _BINARY:
            a, b = _evaluate(left), _evaluate(right)
            if isinstance(op, ast.Pow) and abs(b) > MAX_EXPONENT:
                raise _NotArithmeticError
            if isinstance(op, ast.Pow) and _too_large(a, b):
                raise _NotArithmeticError
            return _BINARY[type(op)](a, b)
        case ast.UnaryOp(op=op, operand=operand) if type(op) in _UNARY:
            return _UNARY[type(op)](_evaluate(operand))
        case ast.Name(id=name) if name in CONSTANTS:
            return CONSTANTS[name]
        case ast.Call(func=ast.Name(id=name), args=[arg], keywords=[]) if name in FUNCTIONS:
            return FUNCTIONS[name](_evaluate(arg))
        case _:
            raise _NotArithmeticError


def _too_large(base: float, exponent: float) -> bool:
    """Whether ``base ** exponent`` is a whole number of more than MAX_POWER_BITS bits."""
    if not (isinstance(base, int) and isinstance(exponent, int)):
        return False
    return exponent > 0 and abs(base) > 1 and abs(base).bit_length() * exponent > MAX_POWER_BITS


def _format(value: float) -> str | None:
    """Integers as integers, other values with SIGNIFICANT_DIGITS; NaN and infinity are not answers."""
    if isinstance(value, int):
        return str(value)
    if math.isnan(value) or math.isinf(value):
        return None
    if value.is_integer() and abs(value) < 10**MAX_INTEGER_DIGITS:
        return str(int(value))
    return f"{value:.{SIGNIFICANT_DIGITS}g}"


def calculate(text: str) -> str | None:
    """The value of an arithmetic expression as text, or None if ``text`` is not one."""
    # The multiplication and division signs people type or paste become Python operators.
    expr = text.strip().replace("^", "**").replace("\u00d7", "*").replace("\u00f7", "/").replace(",", "")
    if not expr or len(expr) > MAX_LENGTH or not any(c.isdigit() for c in expr) or not set(expr) <= _ALLOWED_CHARS:
        return None
    if not any(op in expr for op in "+-*/%(") and not any(f in expr for f in FUNCTIONS):
        return None  # a bare number is a search, not a sum
    if expr.endswith("%"):
        expr = f"({expr[:-1]})/100"
    try:
        return _format(_evaluate(ast.parse(expr, mode="eval")))
    except SyntaxError, ValueError, TypeError, ZeroDivisionError, OverflowError:
        return None
