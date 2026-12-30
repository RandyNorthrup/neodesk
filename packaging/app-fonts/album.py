"""The pictures of all emoji.

Most are from Fluent Emoji, the newest ones from Noto Emoji. Neither has all of those with several persons. As on
Windows, these are put together from single persons.
"""

import json
from collections.abc import Sequence
from functools import cache

from common import FONTS
from fontTools.misc.transform import Identity, Transform
from svg import GRID, Drawing, Layer, Matrix, Picture, edges, moved, put, recolored

type Group = tuple[int, ...]

JOINER = 0x200D
TONES = range(0x1F3FB, 0x1F400)
MAN, WOMAN, PERSON, BOY, GIRL, CHILD = 0x1F468, 0x1F469, 0x1F9D1, 0x1F466, 0x1F467, 0x1F9D2
STANDING, MALE, FEMALE = 0x1F9CD, 0x2642, 0x2640
HEART, KISS, HANDS_JOINED = 0x2764, 0x1F48B, 0x1F91D
GRINNING, TIRED = 0x1F600, 0x1FAE9
RIGHT_HAND, LEFT_HAND = 0x1FAF1, 0x1FAF2
PEOPLE = {MAN, WOMAN, PERSON, BOY, GIRL, CHILD}
# Characters that stand for two or three persons
TOGETHER: dict[int, Group] = {
    0x1F46B: (WOMAN, HANDS_JOINED, MAN),
    0x1F46C: (MAN, HANDS_JOINED, MAN),
    0x1F46D: (WOMAN, HANDS_JOINED, WOMAN),
    0x1F48F: (PERSON, HEART, KISS, PERSON),
    0x1F491: (PERSON, HEART, PERSON),
    0x1F46A: (PERSON, PERSON, CHILD),
}
# The colors of their clothes, from the standing persons
CLOTHES = {MAN: "00a6edff", WOMAN: "8d65c5ff", PERSON: "ff822dff", BOY: "00d26aff", GIRL: "f92f60ff", CHILD: "9b9b9bff"}
# Where the clothes end
FLOOR = 31.0
# Which shapes of the handshake belong to the hand from the left
FIRST_HAND = range(4)
# Hair without a face, and the person with that hair
BALD = 0x1F9B2
HAIR = {0x1F9B0, 0x1F9B1, BALD, 0x1F9B3}
# Which shape of the standing persons are the arms, half the size of a hand, and how far it is from there to the middle
# if two hold hands
ARMS, HAND, TO_HAND = 1, 0.95, 0.6
SQUARE = "M3 3h26v26H3z"
# Only the first of these two is in the list of characters, though both are there
POINTS_LEFT, POINTS_RIGHT = 0x1F448, 0x1F449
# The Noto pictures are on a square of 128 units, and fill more of it
FROM_NOTO = Transform().translate(1.07, 1.07).scale(28 / 30 / 4)


class Pictures:
    """The free pictures by the characters that they stand for, without the sign that asks for a picture."""

    def __init__(self, folder: str, place: Matrix) -> None:
        """Read the lists of a package."""
        lists = [json.loads((FONTS / folder / name).read_bytes()) for name in ("icons.json", "chars.json")]
        self.bodies = {name: icon["body"] for name, icon in lists[0]["icons"].items()}
        self.names = {tuple(int(code, 16) for code in group.split("-")): name for group, name in lists[1].items()}
        self.place = place
        self.mirrored = {}
        for name, alias in lists[0]["aliases"].items():
            if alias.get("hFlip"):
                self.mirrored[name] = alias["parent"]
        # The list of characters doesn't have the names of mirrored pictures
        for group, name in list(self.names.items()):
            for other, parent in self.mirrored.items():
                if name == parent and group[0] == POINTS_LEFT:
                    self.names[POINTS_RIGHT, *group[1:]] = other

    def get(self, group: Group) -> Picture | None:
        """Return the picture of a group of characters."""
        name = self.names.get(group)
        return None if name is None else self.draw(name)

    @cache  # noqa: B019 - there are two of these, for the whole run
    def draw(self, name: str) -> Picture:
        """Return the picture with this name."""
        place = self.place
        if name in self.mirrored:
            name, place = self.mirrored[name], place.transform(Transform(-1, 0, 0, 1, GRID, 0))
        return moved(Drawing(self.bodies[name]).layers, place)


class Album:
    """All pictures, with those that are put together."""

    def __init__(self) -> None:
        """Open the free pictures."""
        self.fluent = Pictures("fluent-emoji", Identity)
        self.noto = Pictures("noto-emoji", FROM_NOTO)

    def picture(self, group: Group) -> Picture | None:
        """Return the picture for a group of characters."""
        return self.part(group) or self.fluent.get(group) or self.persons(group) or self.newer(group)

    def part(self, group: Group) -> Picture | None:
        """Return the picture of something that is only a part of others: a color of skin, or hair."""
        code = group[0]
        if code in TONES:
            return [Layer(SQUARE, self.skin(code)[0])]
        return self.hair(code) if code in HAIR else None

    def newer(self, group: Group) -> Picture | None:
        """Return a picture that only Noto Emoji has."""
        found = self.noto.get(group)
        if found and group == (TIRED,):
            # this face has more than one color there, and all others the same one
            face = max(found, key=lambda layer: edges([layer]).right - edges([layer]).left)
            return recolored(found, {face.color: self.known(GRINNING)[0].color})
        return found

    def persons(self, group: Group) -> Picture | None:
        """Put together the picture of several persons, or of two hands."""
        first, *tone = group
        if first == HANDS_JOINED:
            group = (RIGHT_HAND, *tone, JOINER, LEFT_HAND, *tone)
        elif first in TOGETHER:
            single = [(member, *tone) if member in PEOPLE else (member,) for member in TOGETHER[first]]
            group = tuple(code for part in single for code in (JOINER, *part))[1:]
        parts = split(group)
        members = [part[0] for part in parts]
        if members == [RIGHT_HAND, LEFT_HAND]:
            return self.handshake(*(part[1] if part[1:] else None for part in parts))
        people = [part for part in parts if part[0] in PEOPLE]
        if not people or len(parts) == 1:
            return None
        if HANDS_JOINED in members:
            return self.holding_hands(people)
        if HEART in members:
            return self.couple(people, kiss=KISS in members)
        return self.family(people)

    def known(self, *group: int) -> Picture:
        """Return a picture of Fluent Emoji that has to be there."""
        picture = self.fluent.get(group)
        if picture is None:
            message = f"no picture for {group}"
            raise ValueError(message)
        return picture

    def skin(self, tone: int | None) -> list[str]:
        """Return the color of a skin, and that of its shadows."""
        return [layer.color for layer in self.known(RIGHT_HAND, *([tone] if tone else []))]

    def handshake(self, first: int | None, second: int | None) -> Picture:
        """Color each of two hands."""
        usual = self.skin(None)
        shapes = self.known(HANDS_JOINED)
        out = []
        for i, layer in enumerate(shapes):
            tone = first if i in FIRST_HAND else second
            skin, shadow = self.skin(tone)
            colors = dict(zip(usual, (skin, shadow), strict=True))
            # the color between the two is that of the edge of the hand
            out += recolored([layer], colors) if layer.color in colors else [layer._replace(color=shadow)]
        return out

    def hair(self, code: int) -> Picture:
        """Show hair on a head without a face."""
        _, _, *features = (layer.color for layer in self.known(PERSON, JOINER, BALD))
        picture = self.known(PERSON, JOINER, code)
        # eyebrows can have the color of the hair, which is behind the head
        behind = picture[0]
        return [
            layer
            for layer in picture
            if layer.color not in features and (layer == behind or layer.color != behind.color)
        ]

    def holding_hands(self, persons: Sequence[Group]) -> Picture:
        """Put two standing persons next to each other, and let their hands meet between them."""
        signs = {MAN: (JOINER, MALE), WOMAN: (JOINER, FEMALE), PERSON: ()}
        first, second = (self.known(STANDING, *tone, *signs[person]) for person, *tone in persons)
        apart = edges(first).right - edges(first).left + 2 * TO_HAND
        first, second = moved(first, Identity.translate(-apart / 2, 0)), moved(second, Identity.translate(apart / 2, 0))
        out = [*first, *second]
        for picture, side in ((first, -1), (second, 1)):
            skin = picture[ARMS].color
            arms = edges([picture[ARMS]])
            x, y = GRID / 2 + side * (TO_HAND + HAND), arms.bottom - HAND
            out.append(Layer(f"M{x} {y}L{GRID / 2} {y + HAND / 2}", skin, line=2 * HAND, round_ends=True))
        return out

    def couple(self, persons: Sequence[Group], *, kiss: bool) -> Picture:
        """Put a heart over two heads."""
        first, second = (self.known(*person) for person in persons)
        sign = self.known(KISS) if kiss else self.known(HEART)
        return [*put(first, 1, 15.5, 15), *put(second, 16, 15.5, 15), *put(sign, 6.5, 0, 19)]

    def family(self, persons: Sequence[Group]) -> Picture:
        """Put children in front of one or two grown-ups."""
        adults = [person for person in persons if person[0] in {MAN, WOMAN, PERSON}]
        children = persons[len(adults) :]
        # the middle of each person
        match len(adults), len(children):
            case 2, 1:
                middles = [9.0, 23.0, 16.0]
            case 2, _:
                middles = [9.0, 23.0, 9.5, 22.5]
            case _, 1:
                middles = [9.0, 18.0]
            case _:
                middles = [16.0, 9.5, 22.5]
        out = []
        for person, middle in zip(adults, middles, strict=False):
            out += self.bust(person, middle, 1.5, 13.5)
        for person, middle in zip(children, middles[len(adults) :], strict=True):
            out += self.bust(person, middle, 16, 10.5)
        return out

    def bust(self, person: Group, middle: float, top: float, wide: float) -> Picture:
        """Show a head with shoulders."""
        half, up = wide * 0.62, top + wide * 0.88
        body = f"M{middle - half} {FLOOR}V{up + half * 0.7}Q{middle - half} {up} {middle - half * 0.3} {up}"
        body += f"H{middle + half * 0.3}Q{middle + half} {up} {middle + half} {up + half * 0.7}V{FLOOR}z"
        return [Layer(body, CLOTHES[person[0]]), *put(self.known(*person), middle - wide / 2, top, wide)]


def split(group: Group) -> list[Group]:
    """Take a group apart at its joiners."""
    parts: list[list[int]] = [[]]
    for code in group:
        if code == JOINER:
            parts.append([])
        else:
            parts[-1].append(code)
    return [tuple(part) for part in parts]
