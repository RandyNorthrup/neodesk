"""AC-LAUNCH-3: arithmetic is answered; anything that is not arithmetic is never evaluated."""

import signal

import pytest

from neodesk.launcher.calculator import calculate

TIME_LIMIT_S = 2.0  # the launcher calculates on every keystroke


@pytest.mark.parametrize(
    ("text", "answer"),
    [
        ("2*(3+4)", "14"),
        ("2^10", "1024"),
        ("7/2", "3.5"),
        ("1/3", "0.3333333333"),
        ("sqrt(16)", "4"),
        ("15%", "0.15"),
        ("80*15%", "12"),
        ("-3+1", "-2"),
        ("2 \u00d7 3", "6"),
        ("9 \u00f7 3", "3"),
        ("1,000*2", "2000"),
        ("pi*2", "6.283185307"),
        ("10//3", "3"),
        ("2**0.5", "1.414213562"),
        ("9^999 // 9^998", "9"),  # a power of 3170 bits is still worked out
        ("round(2.6)", "3"),
    ],
)
def test_arithmetic(text: str, answer: str) -> None:
    assert calculate(text) == answer


@pytest.mark.parametrize(
    "text",
    [
        "42",
        "firefox",
        "",
        "1/0",
        "9**9**9",
        "((9^999)^999)^999",  # small exponents, a result of billions of digits: it hung the warm host
        "(9^999)^999",
        "__import__('os').system('true')",
        "().__class__",
        "open('x')",
        "2+",
        "sqrt(-1)",
        "e",
        "1e999*10",
        "True+1",
        "x" * 300,
        "pi.real*2",
        "abs(1, 2)",
    ],
)
def test_not_arithmetic_is_none(text: str) -> None:
    def too_slow(_signum: int, _frame: object) -> None:
        msg = f"calculating {text[:20]!r} did not finish within {TIME_LIMIT_S} s"
        raise AssertionError(msg)

    previous = signal.signal(signal.SIGALRM, too_slow)
    signal.setitimer(signal.ITIMER_REAL, TIME_LIMIT_S)
    try:
        assert calculate(text) is None
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
