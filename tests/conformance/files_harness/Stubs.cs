// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

// The few types Files' extracted helpers name that live in Windows-only or UI code, reduced to what those helpers
// read. Nothing here decides an outcome: every value a case depends on is set by Program.cs from the case.

using System.Xml.Linq;

namespace CommunityToolkit.Mvvm.DependencyInjection
{
	public sealed class Ioc
	{
		public static Ioc Default { get; } = new();

		private readonly Dictionary<Type, object> services = new();

		public void Register<T>(T service) where T : class => services[typeof(T)] = service;

		public T GetRequiredService<T>() where T : class
			=> services.TryGetValue(typeof(T), out var service) ? (T)service : throw new InvalidOperationException($"no {typeof(T)}");

		public T? GetService<T>() where T : class => services.TryGetValue(typeof(T), out var service) ? (T)service : null;
	}
}

namespace Windows.Storage
{
	public enum StorageItemTypes { None = 0, File = 1, Folder = 2 }
}

namespace Files.App.Data.Contracts
{
	public interface IFoldersSettingsService
	{
		SizeUnitTypes SizeUnitFormat { get; }

		bool AreAlternateStreamsVisible { get; }
	}

	public interface IUserSettingsService
	{
		IFoldersSettingsService FoldersSettingsService { get; }
	}
}

namespace Files.App.Helpers
{
	public static class AppLanguageHelper
	{
		public sealed record Language(string Code);

		public static Language PreferredLanguage { get; } = new("en-US");
	}

	public static class ColumnValueHelper
	{
		public static object? GetValue(Files.App.Utils.ListedItem item, string propertyId) => throw new NotSupportedException("shell properties");

		public static string? GetText(Files.App.Utils.ListedItem item, string propertyId) => throw new NotSupportedException("shell properties");

		public static bool IsEmpty(object? value) => throw new NotSupportedException("shell properties");
	}
}

namespace Files.App.Utils.Storage
{
	/// <summary>Sorts by a shell property column (SortOption.Property), which File Explorer does not sort by in
	/// Phase 1: SortingHelper names it, no case reaches it.</summary>
	public sealed class ColumnValueComparer(IComparer<object?> textComparer) : IComparer<object?>
	{
		public int Compare(object? x, object? y) => throw new NotSupportedException("shell properties");
	}
}

namespace Files.App.Extensions
{
	/// <summary>Files' English strings (App/Strings/en-US/Resources.resw), as its resource lookups return them.</summary>
	public static class ResourceStrings
	{
		private static Dictionary<string, string> values = new();

		public static void Load(string reswPath)
		{
			values = XDocument.Load(reswPath).Root!.Elements("data")
				.ToDictionary(e => (string)e.Attribute("name")!, e => (string?)e.Element("value") ?? string.Empty);
		}

		public static string GetLocalizedResource(this string resourceKey)
			=> values.TryGetValue(resourceKey, out var value) ? value : string.Empty;

		public static string ToLocalized(this string resourceKey) => resourceKey.GetLocalizedResource();
	}
}

namespace Files.App.Utils
{
	public class ListedItem
	{
		public string Name { get; set; } = string.Empty;
		public Windows.Storage.StorageItemTypes PrimaryItemAttribute { get; set; }
		public bool IsArchive { get; set; }
		public bool IsShortcut { get; set; }
		public long FileSizeBytes { get; set; }
		public string FileSizeDisplay { get; set; } = string.Empty;
		public DateTimeOffset ItemDateCreatedReal { get; set; }
		public DateTimeOffset ItemDateModifiedReal { get; set; }
		public string ItemType { get; set; } = string.Empty;
		public string? FileExtension { get; set; }
		public string SyncStatusString { get; set; } = string.Empty;
		public string[]? FileTags { get; set; }
		public string ItemPath { get; set; } = string.Empty;

		public string GetRequiredPath() => ItemPath;
	}

	public sealed class RecycleBinItem : ListedItem
	{
		public string ItemOriginalFolder { get; set; } = string.Empty;
		public DateTimeOffset ItemDateDeletedReal { get; set; }
	}
}

namespace Files.Conformance
{
	/// <summary>The moment Files' date grouping takes as "now" (DateTimeOffset.Now in Files).</summary>
	public static class Clock
	{
		public static DateTimeOffset Now { get; set; }
	}

	/// <summary>The registry value Files reads for Explorer's shortcut naming template (none on Linux).</summary>
	public static class Registry
	{
		public static object? ShortcutNameTemplate { get; set; }

		public static object? GetValue(string keyName, string valueName, object? defaultValue)
			=> valueName == "ShortcutNameTemplate" ? ShortcutNameTemplate ?? defaultValue : defaultValue;
	}

	public sealed class FoldersSettings : Files.App.Data.Contracts.IFoldersSettingsService
	{
		public SizeUnitTypes SizeUnitFormat { get; set; }

		public bool AreAlternateStreamsVisible { get; set; }
	}

	public sealed class UserSettings(FoldersSettings folders) : Files.App.Data.Contracts.IUserSettingsService
	{
		public Files.App.Data.Contracts.IFoldersSettingsService FoldersSettingsService => folders;
	}

	internal sealed class DateTimeFormatter : Files.App.Services.DateTimeFormatter.AbstractDateTimeFormatter
	{
		public override string Name => "conformance";

		public override string ToShortLabel(DateTimeOffset offset) => throw new NotSupportedException("not a grouping label");
	}

	/// <summary>A folder holding some names (compared as Linux file systems compare them: exactly), into which a copy
	/// either creates a name or finds it taken.</summary>
	public sealed class Destination(IEnumerable<string> existing)
	{
		private readonly HashSet<string> names = new(existing, StringComparer.Ordinal);

		public string? Created { get; private set; }

		public int Attempts { get; private set; }

		public CopyResult TryCreate(string name)
		{
			Attempts++;
			if (!names.Add(name))
				return new(FileSystemStatusCode.AlreadyExists);
			Created = name;
			return new(FileSystemStatusCode.Success);
		}
	}

	public sealed record CopyResult(FileSystemStatusCode ErrorCode);

	public sealed record NamedFile(string Name);
}
