# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""Members and blocks come out of C# source whole and unchanged, whatever strings and comments they hold."""

import pytest

from tests.conformance import csharp_extract as extract

SOURCE = """using System.IO;
using ByteSize = ByteSizeLib.ByteSize;

namespace Files.App.Extensions
{
	public static class Sample
	{
		private static readonly Dictionary<string, string> table = new()
		{
			{ "a}", "b{" },
		};

		private static char[] Restricted
		{
			get { return ['}', '{', '\\'']; }
		}

		public static string Range(int i) => $"{"0 B".Trim()} - {(i > 0 ? $"{i}}}" : "}")}"; // a } in a comment

		public static string Verbatim() /* { */
		{
			var path = @"C:\\x\\{""quoted""}";
			return path;
		}

		public static void Loop()
		{
			ushort attempt = 1;
			do
			{
				attempt++;
			} while (attempt < 3);
		}
	}
}
"""


def test_a_field_with_an_initializer_ends_at_its_semicolon() -> None:
    text = extract.member(SOURCE, "private static readonly Dictionary<string, string> table")
    assert text.startswith("\t\tprivate static readonly")
    assert text.endswith("};")
    assert '{ "a}", "b{" },' in text


def test_a_property_body_with_braces_in_character_literals_ends_at_its_brace() -> None:
    text = extract.member(SOURCE, "private static char[] Restricted")
    assert text.endswith("}\n\t\t}")
    assert "return ['}', '{', '\\''];" in text


def test_an_expression_body_with_nested_interpolations_ends_at_its_semicolon() -> None:
    text = extract.member(SOURCE, "public static string Range(int i)")
    assert text.endswith('"}")}";')


def test_a_block_body_after_a_comment_and_a_verbatim_string_is_whole() -> None:
    text = extract.member(SOURCE, "public static string Verbatim()")
    assert text.endswith("return path;\n\t\t}")


def test_a_statement_block_runs_from_its_first_line_to_its_end() -> None:
    text = extract.block(SOURCE, "ushort attempt = 1;", "} while (attempt < 3);")
    assert text.startswith("\t\t\tushort attempt = 1;")
    assert text.endswith("} while (attempt < 3);")


def test_usings_and_namespace_are_read() -> None:
    assert extract.usings(SOURCE) == ["using System.IO;", "using ByteSize = ByteSizeLib.ByteSize;"]
    assert extract.namespace(SOURCE) == "Files.App.Extensions"
    assert extract.namespace("namespace A.B;\n") == "A.B"


@pytest.mark.parametrize(
    ("call", "message"),
    [
        (lambda: extract.member(SOURCE, "public static void Missing()"), "found 0 times, expected once"),
        (lambda: extract.member(SOURCE, "public static"), "found 4 times, expected once"),
        (lambda: extract.block(SOURCE, "} while (attempt < 3);", "ushort attempt = 1;"), "comes before its start"),
        (lambda: extract.substitute("a a", {"a": "b"}), "substitution 'a' found 2 times"),
        (lambda: extract.member('void F() { var s = "open;\n}', "void F()"), "unterminated string"),
        (lambda: extract.member("void F() { ( }", "void F()"), "} closes )"),
        (lambda: extract.namespace("class X {}"), "no namespace declaration"),
    ],
)
def test_what_is_not_there_is_refused(call: object, message: str) -> None:
    assert callable(call)
    with pytest.raises(extract.ExtractError, match=message.replace("(", r"\(").replace(")", r"\)")):
        call()


def test_substitutions_replace_exactly_once() -> None:
    assert extract.substitute("var now = DateTimeOffset.Now;", {"DateTimeOffset.Now": "Clock.Now"}) == (
        "var now = Clock.Now;"
    )
