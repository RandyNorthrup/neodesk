// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

// Runs Files' own helpers (extracted verbatim into files/ by tests/conformance/make_files_cases.py) over the inputs
// the maker sends, and prints what they return as JSON. Usage: dotnet FilesConformance.dll INPUT.json RESOURCES.resw

using System.Globalization;
using System.IO;
using System.Text.Encodings.Web;
using System.Text.Json;
using System.Text.Json.Nodes;
using CommunityToolkit.Mvvm.DependencyInjection;
using Files.App.Data.Contracts;
using Files.App.Data.Enums;
using Files.App.Extensions;
using Files.App.Helpers;
using Files.App.Services.DateTimeFormatter;
using Files.App.Utils;
using Files.App.Utils.Storage;
using Files.Conformance;

var english = new CultureInfo("en-US");
CultureInfo.DefaultThreadCurrentCulture = english;
CultureInfo.DefaultThreadCurrentUICulture = english;
CultureInfo.CurrentCulture = english;
CultureInfo.CurrentUICulture = english;

var input = JsonNode.Parse(File.ReadAllText(args[0]))!.AsObject();
Files.App.Extensions.ResourceStrings.Load(args[1]);

var folders = new FoldersSettings();
Ioc.Default.Register<IFoldersSettingsService>(folders);
Ioc.Default.Register<IUserSettingsService>(new UserSettings(folders));
Ioc.Default.Register<IDateTimeFormatter>(new DateTimeFormatter());

static int Sign(int value) => Math.Sign(value);
static JsonArray Texts(IEnumerable<string?> values) => new(values.Select(v => (JsonNode?)JsonValue.Create(v)).ToArray());
static IEnumerable<JsonNode> Items(JsonObject input, string key) => input[key]!.AsArray().Select(n => n!);

var output = new JsonObject();
var comparer = NaturalStringComparer.GetForProcessor();

// Natural sort: every ordered pair of names, then whole lists sorted as SortingHelper sorts names (a stable OrderBy).
var pool = Items(input, "natural_names").Select(n => (string)n!).ToList();
output["natural_compare"] = new JsonArray(pool.Select(x =>
	(JsonNode)new JsonArray(pool.Select(y => (JsonNode)JsonValue.Create(Sign(comparer.Compare(x, y)))).ToArray())).ToArray());
output["natural_sorted"] = new JsonArray(Items(input, "natural_lists")
	.Select(list => (JsonNode)Texts(list.AsArray().Select(n => (string)n!).OrderBy(name => (object?)name, comparer))).ToArray());

// Sizes, in both of Settings' unit formats.
var sizes = Items(input, "sizes").Select(n => (long)n!).ToList();
foreach (var format in new[] { SizeUnitTypes.BinaryUnits, SizeUnitTypes.DecimalUnits })
{
	folders.SizeUnitFormat = format;
	output[$"size_{format}"] = Texts(sizes.Select(s => s.ToSizeString()));
	output[$"long_size_{format}"] = Texts(sizes.Select(s => s.ToLongSizeString()));
}
output["bytesize_short"] = Texts(sizes.Where(s => s >= 0).Select(s => Files.App.Data.Models.ByteSize.FromBytes((ulong)s).ShortString));
output["bytesize_long"] = Texts(sizes.Where(s => s >= 0).Select(s => Files.App.Data.Models.ByteSize.FromBytes((ulong)s).LongString));

// Grouping: the size groups, and the keys items are grouped by.
output["group_size"] = new JsonArray(sizes.Select(s =>
{
	var (key, text, range, index) = GroupingHelper.GetGroupSizeInfo(s);
	return (JsonNode)new JsonObject { ["key"] = key, ["text"] = text, ["range"] = range, ["index"] = index, ["selector_key"] = GroupingHelper.GetGroupSizeKey(s) };
}).ToArray());

var byName = GroupingHelper.GetItemGroupKeySelector(GroupOption.Name, GroupByDateUnit.Year)!;
output["group_name"] = Texts(Items(input, "group_names").Select(n => byName(new ListedItem { Name = (string)n! })));

var byType = GroupingHelper.GetItemGroupKeySelector(GroupOption.FileType, GroupByDateUnit.Year)!;
output["group_type"] = Texts(Items(input, "group_types").Select(n => byType(new ListedItem
{
	PrimaryItemAttribute = (bool)n["folder"]! ? Windows.Storage.StorageItemTypes.Folder : Windows.Storage.StorageItemTypes.File,
	IsShortcut = (bool)n["shortcut"]!,
	ItemType = (string)n["item_type"]!,
	FileExtension = (string?)n["extension"],
})));

var byFolder = GroupingHelper.GetItemGroupKeySelector(GroupOption.FolderPath, GroupByDateUnit.Year)!;
output["group_folder"] = Texts(Items(input, "group_paths").Select(n => byFolder(new ListedItem { ItemPath = (string)n! })));

var formatter = Ioc.Default.GetRequiredService<IDateTimeFormatter>();
output["group_date"] = new JsonArray(Items(input, "group_dates").Select(n =>
{
	Clock.Now = DateTimeOffset.Parse((string)n["now"]!, CultureInfo.InvariantCulture);
	var label = formatter.ToTimeSpanLabel(DateTimeOffset.Parse((string)n["time"]!, CultureInfo.InvariantCulture), Enum.Parse<GroupByDateUnit>((string)n["unit"]!));
	return (JsonNode)new JsonObject { ["text"] = label.Text, ["glyph"] = label.Glyph, ["index"] = label.Index };
}).ToArray());

// Names: what Files accepts, how it cleans a name, what it calls a shortcut, and which name a copy ends up with.
var names = Items(input, "valid_names").Select(n => (string)n!).ToList();
foreach (var streams in new[] { false, true })
{
	folders.AreAlternateStreamsVisible = streams;
	output[$"valid_streams_{streams}"] = new JsonArray(names.Select(name => (JsonNode)new JsonObject
	{
		["valid"] = FilesystemHelpers.IsValidForFilename(name),
		["restricted_characters"] = FilesystemHelpers.ContainsRestrictedCharacters(name),
		["restricted_name"] = FilesystemHelpers.ContainsRestrictedFileName(name),
		["filtered"] = FilesystemHelpers.FilterRestrictedCharacters(name),
	}).ToArray());
}

output["shortcut_names"] = Texts(Items(input, "shortcut_names").Select(n =>
{
	Registry.ShortcutNameTemplate = (string?)n["template"];
	return FilesystemHelpers.GetShortcutNamingPreference((string?)n["name"]);
}));

output["unique_names"] = new JsonArray(Items(input, "unique_names").Select(n =>
{
	var destination = new Destination(n["existing"]!.AsArray().Select(e => (string)e!));
	UniqueNames.Copy((string)n["name"]!, destination);
	return (JsonNode)new JsonObject { ["created"] = destination.Created, ["attempts"] = destination.Attempts };
}).ToArray());

// Sorting: each item set ordered by SortingHelper.OrderFileList under each setting; the order as input indices.
static DateTimeOffset FromMicroseconds(JsonNode? node) => DateTimeOffset.UnixEpoch.AddTicks((long)node! * 10);
static ListedItem SortItem(JsonNode n)
{
	var recycle = n["recycle"];
	ListedItem item = recycle is null ? new ListedItem() : new RecycleBinItem
	{
		ItemOriginalFolder = (string)recycle["original_folder"]!,
		ItemDateDeletedReal = FromMicroseconds(recycle["deleted"]),
	};
	item.Name = (string)n["name"]!;
	item.PrimaryItemAttribute = (bool)n["folder"]! ? Windows.Storage.StorageItemTypes.Folder : Windows.Storage.StorageItemTypes.File;
	item.IsShortcut = (bool)n["shortcut"]!;
	item.IsArchive = (bool)n["archive"]!;
	item.ItemDateModifiedReal = FromMicroseconds(n["modified"]);
	item.ItemDateCreatedReal = FromMicroseconds(n["created"]);
	item.ItemType = (string)n["type"]!;
	item.FileSizeBytes = (long)n["size"]!;
	item.ItemPath = (string)n["path"]!;
	item.FileTags = n["tags"]?.AsArray().Select(t => (string)t!).ToArray();
	return item;
}
var sortSets = Items(input, "sort_sets").Select(set => set["items"]!.AsArray().Select(n => SortItem(n!)).ToList()).ToList();
output["sort_orders"] = new JsonArray(Items(input, "sort_settings").Select(s =>
{
	var items = sortSets[(int)s["set"]!];
	var place = new Dictionary<ListedItem, int>(ReferenceEqualityComparer.Instance);
	for (var i = 0; i < items.Count; i++)
		place[items[i]] = i;
	var ordered = SortingHelper.OrderFileList(items, Enum.Parse<SortOption>((string)s["option"]!),
		Enum.Parse<SortDirection>((string)s["direction"]!), (bool)s["alongside"]!, (bool)s["files_first"]!);
	return (JsonNode)new JsonArray(ordered.Select(item => (JsonNode)JsonValue.Create(place[item])).ToArray());
}).ToArray());

var options = new JsonSerializerOptions { Encoder = JavaScriptEncoder.UnsafeRelaxedJsonEscaping };
Console.Out.Write(output.ToJsonString(options));
