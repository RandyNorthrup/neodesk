"""The key OSD: the top-row keys make their change and show a rose gold card at the top right.

Recreated from desktop-menus' ``osd`` and ``osd.py`` (desktop-osd.service): the same actions, card, place, timing
and arithmetic. The card lives in the warm host; ``neodesk osd <action>`` hands it the action, and when the host is
not running makes the change itself, without a card, so the keys keep working.

    keys     the actions (no imports: the command line lists them)
    cards    what each card shows
    actions  the changes, through logind, WirePlumber and MPRIS
    players  the media players (MPRIS)
    card     the card on screen (GTK)
"""
