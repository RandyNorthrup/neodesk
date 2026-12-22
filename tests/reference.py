# SPDX-License-Identifier: MIT
# Copyright (c) 2026 Randy Northrup

"""The upstream sources File Explorer is ported from, fetched read-only at their pinned revisions into a cache.

File Explorer (``crates/neodesk-explorer*``) translates files-community/Files at one pinned commit, and the
helpers Files carries (ByteSizeLib); its look comes from WinUI 3's theme resources at the release Files builds
against (docs/native/files-port.md, "Reference source"). None of them is kept in the repository: each is fetched
here, at its pinned revision, into the test cache below the real home (``~/.cache/neodesk-tests``, as the plan's
fetch command puts Files there), and read as data only. A copy whose revision mark is missing or different is
fetched again. Deleting the cache is always safe.

Run ``python -m tests.reference`` to fetch everything, or ``python -m tests.reference --remove`` to delete it.
"""

import argparse
import io
import os
import pwd
import shutil
import sys
import tarfile
import tempfile
import time
import urllib.parse
import urllib.request
from dataclasses import dataclass
from pathlib import Path

CACHE = Path(
    os.environ.get("NEODESK_REFERENCE_CACHE") or Path(pwd.getpwuid(os.getuid()).pw_dir) / ".cache" / "neodesk-tests"
)
REVISION_MARK = ".neodesk-revision"
FETCH_TIMEOUT_S = 300
CODELOAD = "https://codeload.github.com/{repository}/tar.gz/{revision}"
RAW = "https://raw.githubusercontent.com/{repository}/{revision}/{path}"


class UpstreamUnavailableError(RuntimeError):
    """An upstream source could not be fetched."""


@dataclass(frozen=True)
class Upstream:
    """A repository at a pinned commit; ``paths`` limits the fetch to those files (empty: the whole tree)."""

    name: str  # the cache folder: <CACHE>/<name>-src
    repository: str  # owner/name on GitHub
    revision: str  # the full commit id
    paths: tuple[str, ...] = ()

    @property
    def short(self) -> str:
        """The abbreviated commit, as port headers name it."""
        return self.revision[:7]

    @property
    def folder(self) -> Path:
        """Where the copy lives."""
        return CACHE / f"{self.name}-src"


FILES = Upstream("files", "files-community/Files", "802ee6831f6882880c5d0613ddab67bd17d3965f")
BYTESIZE = Upstream("bytesize", "omar/ByteSize", "28f1bd5aa265c4a436e4091cf85fc7ad76bd5083")  # v2.1.2, as Files uses
WINUI_REVISION = "1b5b1a0ccc05ce5c8b5931dc303666975b57f498"  # winui3/release/2.7.0: Files builds on WindowsAppSDK 2.7.0
# .NET's collation rules for case-insensitive comparison (crates/neodesk-explorer-core/src/dotnet_collation.rs), at
# the release of the .NET 10 runtime the conformance cases are made with (v10.0.14).
DOTNET_RUNTIME = Upstream(
    "dotnet-runtime",
    "dotnet/runtime",
    "6aa72daa24f66c01c3d7b6a32519e9d21396deec",
    ("LICENSE.TXT", "src/native/libs/System.Globalization.Native/pal_collation.c"),
)
# The Windows Community Toolkit's SettingsCard (crates/neodesk-explorer/src/card_layout.rs): Files' Settings pages are
# built of it.
COMMUNITY_TOOLKIT = Upstream(
    "community-toolkit",
    "CommunityToolkit/Windows",
    "a784bad65e897e65794c5646dadb142d15756274",
    ("License.md", "components/SettingsControls/src/SettingsCard/SettingsCard.xaml"),
)
UPSTREAMS = {upstream.repository: upstream for upstream in (FILES, BYTESIZE, DOTNET_RUNTIME, COMMUNITY_TOOLKIT)}
# WinUI's controls' theme resources and default styles as its release build merges them: the build's own lists
# (ProjectImports.targets and each feature's .vcxitems, which give every page's type and priority), the pages they
# list for themeresources.xaml and generic.xaml (not the perf2026 set, which Files does not enable), and the
# framework's generic.xaml. Fetched file by file: the repository is too large to fetch whole.
WINUI_PATHS = (
    "src/controls/ProjectImports.targets",
    "src/controls/dev/TestHooks/TestHooks.vcxitems",
    "src/controls/dev/Common/Common.vcxitems",
    "src/controls/dev/SystemBackdropElement/SystemBackdropElement.vcxitems",
    "src/controls/dev/CommonStyles/CommonStyles.vcxitems",
    "src/controls/dev/RatingControl/RatingControl.vcxitems",
    "src/controls/dev/InfoBadge/InfoBadge.vcxitems",
    "src/controls/dev/NavigationView/NavigationView.vcxitems",
    "src/controls/dev/ColorPicker/ColorPicker.vcxitems",
    "src/controls/dev/Collections/Collections.vcxitems",
    "src/controls/dev/CommandBarFlyout/CommandBarFlyout.vcxitems",
    "src/controls/dev/Effects/Microsoft.UI.Private.Composition.Effects.vcxitems",
    "src/controls/dev/PersonPicture/PersonPicture.vcxitems",
    "src/controls/dev/ResourceHelper/ResourceHelper.vcxitems",
    "src/controls/dev/PullToRefresh/RefreshContainer/RefreshContainer.vcxitems",
    "src/controls/dev/PullToRefresh/RefreshVisualizer/RefreshVisualizer.vcxitems",
    "src/controls/dev/PullToRefresh/ScrollViewerIRefreshInfoProviderAdapter/ScrollViewerIRefreshInfoProviderAdapter.vcxitems",
    "src/controls/dev/MenuBar/MenuBar.vcxitems",
    "src/controls/dev/Materials/Acrylic/AcrylicBrush.vcxitems",
    "src/controls/dev/Materials/DesktopAcrylicBackdrop/DesktopAcrylicBackdrop.vcxitems",
    "src/controls/dev/Materials/MicaBackdrop/MicaBackdrop.vcxitems",
    "src/controls/dev/Materials/Reveal/RevealBrush.vcxitems",
    "src/controls/dev/TreeView/TreeView.vcxitems",
    "src/controls/dev/Telemetry/Telemetry.vcxitems",
    "src/controls/dev/ParallaxView/ParallaxView.vcxitems",
    "src/controls/dev/ScrollPresenter/ScrollPresenter.vcxitems",
    "src/controls/dev/ScrollView/ScrollView.vcxitems",
    "src/controls/dev/ItemsView/ItemsView.vcxitems",
    "src/controls/dev/Lights/Lights.vcxitems",
    "src/controls/dev/Repeater/Repeater.vcxitems",
    "src/controls/dev/SwipeControl/SwipeControl.vcxitems",
    "src/controls/dev/TwoPaneView/TwoPaneView.vcxitems",
    "src/controls/dev/PullToRefresh/PTRTracing/PTRTracing.vcxitems",
    "src/controls/dev/SplitButton/SplitButton.vcxitems",
    "src/controls/dev/LayoutPanel/LayoutPanel.vcxitems",
    "src/controls/dev/WrapPanel/WrapPanel.vcxitems",
    "src/controls/dev/DropDownButton/DropDownButton.vcxitems",
    "src/controls/dev/RadioButtons/RadioButtons.vcxitems",
    "src/controls/dev/IconSource/IconSource.vcxitems",
    "src/controls/dev/Interactions/ButtonInteraction/ButtonInteraction.vcxitems",
    "src/controls/dev/Interactions/SliderInteraction/SliderInteraction.vcxitems",
    "src/controls/dev/TeachingTip/TeachingTip.vcxitems",
    "src/controls/dev/RadioMenuFlyoutItem/RadioMenuFlyoutItem.vcxitems",
    "src/controls/dev/AnimatedVisualPlayer/AnimatedVisualPlayer.vcxitems",
    "src/controls/dev/TabView/TabView.vcxitems",
    "src/controls/dev/AutoSuggestBox/AutoSuggestBox.vcxitems",
    "src/controls/dev/ComboBox/ComboBox.vcxitems",
    "src/controls/dev/SplitView/SplitView.vcxitems",
    "src/controls/dev/ProgressBar/ProgressBar.vcxitems",
    "src/controls/dev/ProgressRing/ProgressRing.vcxitems",
    "src/controls/dev/NumberBox/NumberBox.vcxitems",
    "src/controls/dev/RadialGradientBrush/RadialGradientBrush.vcxitems",
    "src/controls/dev/Expander/Expander.vcxitems",
    "src/controls/dev/PagerControl/PagerControl.vcxitems",
    "src/controls/dev/InfoBar/InfoBar.vcxitems",
    "src/controls/dev/Breadcrumb/Breadcrumb.vcxitems",
    "src/controls/dev/PipsPager/PipsPager.vcxitems",
    "src/controls/dev/ImageIcon/ImageIcon.vcxitems",
    "src/controls/dev/AnimatedIcon/AnimatedIcon.vcxitems",
    "src/controls/dev/MonochromaticOverlayPresenter/MonochromaticOverlayPresenter.vcxitems",
    "src/controls/dev/WebView2/WebView2.vcxitems",
    "src/controls/dev/ItemContainer/ItemContainer.vcxitems",
    "src/controls/dev/AnnotatedScrollBar/AnnotatedScrollBar.vcxitems",
    "src/controls/dev/MapControl/MapControl.vcxitems",
    "src/controls/dev/SelectorBar/SelectorBar.vcxitems",
    "src/controls/dev/TitleBar/TitleBar.vcxitems",
    "src/controls/dev/InkCanvas/InkCanvas.vcxitems",
    "src/controls/dev/InkToolBar/InkToolBar.vcxitems",
    "src/controls/dev/AnnotatedScrollBar/AnnotatedScrollBar.xaml",
    "src/controls/dev/AnnotatedScrollBar/AnnotatedScrollBar_themeresources.xaml",
    "src/controls/dev/AutoSuggestBox/AutoSuggestBox_themeresources.xaml",
    "src/controls/dev/Breadcrumb/BreadcrumbBar.xaml",
    "src/controls/dev/Breadcrumb/BreadcrumbBar_themeresources.xaml",
    "src/controls/dev/ColorPicker/ColorPicker.xaml",
    "src/controls/dev/ColorPicker/ColorPicker_themeresources.xaml",
    "src/controls/dev/ColorPicker/ColorSpectrum.xaml",
    "src/controls/dev/ComboBox/ComboBox_themeresources.xaml",
    "src/controls/dev/CommandBarFlyout/CommandBarFlyout.xaml",
    "src/controls/dev/CommandBarFlyout/CommandBarFlyout_themeresources.xaml",
    "src/controls/dev/CommonStyles/AppBarButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/AppBarSeparator_themeresources.xaml",
    "src/controls/dev/CommonStyles/AppBarToggleButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/Button_themeresources.xaml",
    "src/controls/dev/CommonStyles/CalendarDatePicker_themeresources.xaml",
    "src/controls/dev/CommonStyles/CalendarView_themeresources.xaml",
    "src/controls/dev/CommonStyles/CheckBox_themeresources.xaml",
    "src/controls/dev/CommonStyles/CommandBar_themeresources.xaml",
    "src/controls/dev/CommonStyles/Common_themeresources.xaml",
    "src/controls/dev/CommonStyles/Common_themeresources_any.xaml",
    "src/controls/dev/CommonStyles/ContentDialog_themeresources.xaml",
    "src/controls/dev/CommonStyles/CornerRadius_themeresources.xaml",
    "src/controls/dev/CommonStyles/DatePicker_themeresources.xaml",
    "src/controls/dev/CommonStyles/DateTimePickerFlyout_themeresources.xaml",
    "src/controls/dev/CommonStyles/Deprecated_themeresources.xaml",
    "src/controls/dev/CommonStyles/Deprecated_themeresources_any.xaml",
    "src/controls/dev/CommonStyles/FlipViewItem_themeresources.xaml",
    "src/controls/dev/CommonStyles/FlipView_themeresources.xaml",
    "src/controls/dev/CommonStyles/FlyoutPresenter_themeresources.xaml",
    "src/controls/dev/CommonStyles/GridViewItem_themeresources.xaml",
    "src/controls/dev/CommonStyles/HyperlinkButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/Hyperlink_themeresources.xaml",
    "src/controls/dev/CommonStyles/ListBox_themeresources.xaml",
    "src/controls/dev/CommonStyles/ListViewItem_themeresources.xaml",
    "src/controls/dev/CommonStyles/MediaTransportControls_themeresources.xaml",
    "src/controls/dev/CommonStyles/MenuFlyout_themeresources.xaml",
    "src/controls/dev/CommonStyles/PasswordBox_themeresources.xaml",
    "src/controls/dev/CommonStyles/Pivot_themeresources.xaml",
    "src/controls/dev/CommonStyles/RadioButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/RepeatButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/RichEditBox_themeresources.xaml",
    "src/controls/dev/CommonStyles/ScrollBar_themeresources.xaml",
    "src/controls/dev/CommonStyles/ScrollViewer_themeresources.xaml",
    "src/controls/dev/CommonStyles/Slider_themeresources.xaml",
    "src/controls/dev/CommonStyles/TextBlock_themeresources.xaml",
    "src/controls/dev/CommonStyles/TextBox_themeresources.xaml",
    "src/controls/dev/CommonStyles/TimePicker_themeresources.xaml",
    "src/controls/dev/CommonStyles/ToggleButton_themeresources.xaml",
    "src/controls/dev/CommonStyles/ToggleSwitch_themeresources.xaml",
    "src/controls/dev/CommonStyles/ToolTip_themeresources.xaml",
    "src/controls/dev/DropDownButton/DropDownButton.xaml",
    "src/controls/dev/DropDownButton/DropDownButton_themeresources.xaml",
    "src/controls/dev/Expander/Expander.xaml",
    "src/controls/dev/Expander/Expander_themeresources.xaml",
    "src/controls/dev/ImageIcon/ImageIcon.xaml",
    "src/controls/dev/ImageIcon/ImageIcon_themeresources.xaml",
    "src/controls/dev/InfoBadge/InfoBadge.xaml",
    "src/controls/dev/InfoBadge/InfoBadge_themeresources.xaml",
    "src/controls/dev/InfoBar/InfoBar.xaml",
    "src/controls/dev/InfoBar/InfoBar_themeresources.xaml",
    "src/controls/dev/InkToolBar/InkToolBar_themeresources.xaml",
    "src/controls/dev/InkToolBar/InkToolbar.xaml",
    "src/controls/dev/ItemContainer/ItemContainer.xaml",
    "src/controls/dev/ItemContainer/ItemContainer_themeresources.xaml",
    "src/controls/dev/ItemsView/ItemsView.xaml",
    "src/controls/dev/ItemsView/ItemsView_themeresources.xaml",
    "src/controls/dev/MapControl/MapControl.xaml",
    "src/controls/dev/Materials/Acrylic/AcrylicBrush_themeresources.xaml",
    "src/controls/dev/Materials/Reveal/RevealBrush_themeresources.xaml",
    "src/controls/dev/MenuBar/MenuBar.xaml",
    "src/controls/dev/MenuBar/MenuBarItem.xaml",
    "src/controls/dev/MenuBar/MenuBar_themeresources.xaml",
    "src/controls/dev/NavigationView/NavigationBackButton.xaml",
    "src/controls/dev/NavigationView/NavigationBackButton_themeresources.xaml",
    "src/controls/dev/NavigationView/NavigationView.xaml",
    "src/controls/dev/NavigationView/NavigationView_themeresources.xaml",
    "src/controls/dev/NumberBox/NumberBox.xaml",
    "src/controls/dev/NumberBox/NumberBox_themeresources.xaml",
    "src/controls/dev/PagerControl/PagerControl.xaml",
    "src/controls/dev/PagerControl/PagerControl_themeresources.xaml",
    "src/controls/dev/PersonPicture/PersonPicture.xaml",
    "src/controls/dev/PersonPicture/PersonPicture_themeresources.xaml",
    "src/controls/dev/PipsPager/PipsPager.xaml",
    "src/controls/dev/PipsPager/PipsPager_themeresources.xaml",
    "src/controls/dev/ProgressBar/ProgressBar.xaml",
    "src/controls/dev/ProgressBar/ProgressBar_themeresources.xaml",
    "src/controls/dev/ProgressRing/ProgressRing.xaml",
    "src/controls/dev/ProgressRing/ProgressRing_themeresources.xaml",
    "src/controls/dev/PullToRefresh/RefreshContainer/RefreshContainer.xaml",
    "src/controls/dev/PullToRefresh/RefreshContainer/RefreshContainer_themeresources.xaml",
    "src/controls/dev/PullToRefresh/RefreshVisualizer/RefreshVisualizer.xaml",
    "src/controls/dev/PullToRefresh/RefreshVisualizer/RefreshVisualizer_themeresources.xaml",
    "src/controls/dev/RadioButtons/RadioButton.xaml",
    "src/controls/dev/RadioButtons/RadioButtons.xaml",
    "src/controls/dev/RadioButtons/RadioButtons_themeresources.xaml",
    "src/controls/dev/RadioMenuFlyoutItem/RadioMenuFlyoutItem_themeresources.xaml",
    "src/controls/dev/RatingControl/RatingControl.xaml",
    "src/controls/dev/RatingControl/RatingControl_themeresources.xaml",
    "src/controls/dev/ScrollView/ScrollView.xaml",
    "src/controls/dev/ScrollView/ScrollView_themeresources.xaml",
    "src/controls/dev/SelectorBar/SelectorBar.xaml",
    "src/controls/dev/SelectorBar/SelectorBar_themeresources.xaml",
    "src/controls/dev/SplitButton/SplitButton.xaml",
    "src/controls/dev/SplitButton/SplitButton_themeresources.xaml",
    "src/controls/dev/SplitView/SplitView_themeresources.xaml",
    "src/controls/dev/SwipeControl/SwipeControl.xaml",
    "src/controls/dev/SwipeControl/SwipeControl_themeresources.xaml",
    "src/controls/dev/TabView/TabView.xaml",
    "src/controls/dev/TabView/TabView_themeresources.xaml",
    "src/controls/dev/TeachingTip/TeachingTip.xaml",
    "src/controls/dev/TeachingTip/TeachingTip_themeresources.xaml",
    "src/controls/dev/TitleBar/TitleBar.xaml",
    "src/controls/dev/TitleBar/TitleBar_themeresources.xaml",
    "src/controls/dev/TreeView/TreeView.xaml",
    "src/controls/dev/TreeView/TreeViewItem.xaml",
    "src/controls/dev/TreeView/TreeView_themeresources.xaml",
    "src/controls/dev/TwoPaneView/TwoPaneView.xaml",
    "src/dxaml/xcp/dxaml/themes/generic.xaml",
)
WINUI = Upstream("winui", "microsoft/microsoft-ui-xaml", WINUI_REVISION, WINUI_PATHS)
# Fluent UI System Icons (MIT), the Segoe Fluent Icons family's open set (decision Q5): Windows 11's caption-button
# glyphs (minimise, maximise, restore, close) for File Explorer's title bar. Release 1.1.344.
FLUENT_ICONS = Upstream(
    "fluent-icons",
    "microsoft/fluentui-system-icons",
    "a347af95478f989038cccbf085978865264c048a",
    (
        "LICENSE",
        "assets/Subtract/SVG/ic_fluent_subtract_16_regular.svg",
        "assets/Square/SVG/ic_fluent_square_16_regular.svg",
        "assets/Square Multiple/SVG/ic_fluent_square_multiple_16_regular.svg",
        "assets/Dismiss/SVG/ic_fluent_dismiss_16_regular.svg",
        "assets/Chevron Right/SVG/ic_fluent_chevron_right_12_regular.svg",
        "assets/Chevron Down/SVG/ic_fluent_chevron_down_12_regular.svg",
        "assets/Chevron Up/SVG/ic_fluent_chevron_up_12_regular.svg",
        "assets/More Horizontal/SVG/ic_fluent_more_horizontal_16_regular.svg",
        "assets/Arrow Clockwise/SVG/ic_fluent_arrow_clockwise_16_regular.svg",
        "assets/Folder/SVG/ic_fluent_folder_16_regular.svg",
        "assets/Document/SVG/ic_fluent_document_16_regular.svg",
        "assets/Folder Open/SVG/ic_fluent_folder_open_16_regular.svg",
        "assets/Window Console/SVG/ic_fluent_window_console_20_regular.svg",
        "assets/Grid/SVG/ic_fluent_grid_16_regular.svg",
        "assets/Star/SVG/ic_fluent_star_32_color.svg",
        "assets/Checkmark/SVG/ic_fluent_checkmark_12_regular.svg",
        "assets/Caret Up/SVG/ic_fluent_caret_up_12_filled.svg",
        "assets/Line Horizontal 3/SVG/ic_fluent_line_horizontal_3_16_regular.svg",
    ),
)


def _download(url: str) -> bytes:
    if not url.startswith("https://"):
        msg = f"refusing a non-HTTPS reference URL: {url}"
        raise UpstreamUnavailableError(msg)
    last_error: OSError | None = None
    for attempt in range(3):
        try:
            with urllib.request.urlopen(url, timeout=FETCH_TIMEOUT_S) as response:  # noqa: S310 - HTTPS checked above
                data: bytes = response.read()
        except OSError as error:
            last_error = error
            if attempt < 2:
                time.sleep(attempt + 1)
                continue
        else:
            return data
    msg = f"could not fetch {url}: {last_error}"
    raise UpstreamUnavailableError(msg) from last_error


def _fetch_tree(upstream: Upstream, into: Path) -> None:
    data = _download(CODELOAD.format(repository=upstream.repository, revision=upstream.revision))
    with tarfile.open(fileobj=io.BytesIO(data), mode="r:gz") as archive:
        members = []
        for member in archive.getmembers():
            _, _, rest = member.name.partition("/")  # GitHub's tarballs hold one top folder: strip it
            if rest:
                member.name = rest
                members.append(member)
        archive.extractall(into, members=members, filter="data")


def _fetch_paths(upstream: Upstream, into: Path) -> None:
    for path in upstream.paths:
        target = into / path
        if into not in target.resolve().parents:
            msg = f"reference path leaves its folder: {path}"
            raise UpstreamUnavailableError(msg)
        target.parent.mkdir(parents=True, exist_ok=True)
        url = RAW.format(repository=upstream.repository, revision=upstream.revision, path=urllib.parse.quote(path))
        target.write_bytes(_download(url))


def _mark(upstream: Upstream) -> str:
    return "\n".join((upstream.repository, upstream.revision, *upstream.paths)) + "\n"


def ensure(upstream: Upstream) -> Path:
    """The folder holding ``upstream`` at its pinned revision, fetched first if it is not there yet."""
    folder = upstream.folder
    mark = folder / REVISION_MARK
    if mark.is_file() and mark.read_text(encoding="utf-8") == _mark(upstream):
        return folder
    CACHE.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=f".{upstream.name}-", dir=CACHE))
    try:
        if upstream.paths:
            _fetch_paths(upstream, staging)
        else:
            _fetch_tree(upstream, staging)
        (staging / REVISION_MARK).write_text(_mark(upstream), encoding="utf-8")
        shutil.rmtree(folder, ignore_errors=True)
        staging.rename(folder)
    finally:
        shutil.rmtree(staging, ignore_errors=True)
    return folder


def remove() -> None:
    """Delete every fetched copy (they are fetched again when next needed)."""
    for upstream in (*UPSTREAMS.values(), WINUI, FLUENT_ICONS):
        shutil.rmtree(upstream.folder, ignore_errors=True)


def main(argv: list[str]) -> int:
    """Fetch (or with --remove, delete) the pinned upstream sources."""
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--remove", action="store_true", help="delete the fetched copies instead")
    args = parser.parse_args(argv)
    if args.remove:
        remove()
        return 0
    for upstream in (*UPSTREAMS.values(), WINUI, FLUENT_ICONS):
        print(ensure(upstream))  # noqa: T201 - the command's output
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
