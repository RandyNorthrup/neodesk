// SPDX-License-Identifier: MIT
// Copyright (c) 2027 Randy Northrup

// What PowerShell has on Windows and lacks on Linux, for the install scripts of Chocolatey packages: the registry as a
// drive, and the folders, the variables, and the version of Windows in [Environment]. Both speak about the app's own
// Wine prefix ($env:NEODESK_WINEPREFIX), not about NeoDesk. neodesk-choco-helpers.psm1 compiles this file.
//
// The registry is read from the files in which Wine keeps it. Changes are visible at once, and TakeChanges() hands them
// out as a .reg file that Wine's regedit imports.

using System;
using System.Collections.Generic;
using System.Collections.ObjectModel;
using System.Diagnostics;
using System.Globalization;
using System.IO;
using System.Linq;
using System.Management.Automation;
using System.Management.Automation.Provider;
using System.Reflection;
using System.Text;
using System.Text.RegularExpressions;
using System.Threading;
using Microsoft.Win32;

namespace NeoDesk.Windows
{
    public static class ListedFile
    {
        private static readonly FieldInfo Text = typeof(FileSystemInfo).GetField("OriginalPath", BindingFlags.Instance | BindingFlags.NonPublic);

        /// <summary>Make the name the text of a file, as .NET Framework does for those of a listed folder.</summary>
        public static void ShowName(FileSystemInfo file) => Text?.SetValue(file, file.Name);
    }

    internal sealed class RegistryValue
    {
        public RegistryValueKind Kind;
        public object Data;
    }

    internal sealed class RegistryNode
    {
        public readonly string Name;
        public readonly SortedDictionary<string, RegistryNode> Keys = new(StringComparer.OrdinalIgnoreCase);
        public readonly SortedDictionary<string, RegistryValue> Values = new(StringComparer.OrdinalIgnoreCase);

        public RegistryNode(string name) { Name = name; }

        public RegistryNode Child(string name)
        {
            if (!Keys.TryGetValue(name, out RegistryNode child))
            {
                child = new RegistryNode(name);
                Keys.Add(name, child);
            }
            return child;
        }
    }

    /// <summary>The registry of the Wine prefix in $env:NEODESK_WINEPREFIX.</summary>
    public static class WineRegistry
    {
        private const int RegLink = 6;
        private const string Machine = "HKEY_LOCAL_MACHINE";
        private const string User = "HKEY_CURRENT_USER";
        private const string Users = "HKEY_USERS";
        private const string Classes = "HKEY_CLASSES_ROOT";
        private const string Config = "HKEY_CURRENT_CONFIG";
        private const string WineUser = "S-1-5-21-0-0-0-1000";

        /// <summary>Wine saves a changed registry after 30 seconds, and when the last program has ended.</summary>
        private static readonly TimeSpan SavedAfter = TimeSpan.FromSeconds(32);

        private static readonly Dictionary<string, string> Hives = new(StringComparer.OrdinalIgnoreCase)
        {
            [Machine] = Machine, ["HKLM"] = Machine, [User] = User, ["HKCU"] = User, [Users] = Users, ["HKU"] = Users,
            [Classes] = Classes, ["HKCR"] = Classes, [Config] = Config, ["HKCC"] = Config,
        };

        private static readonly string[] Files = { "system.reg", "user.reg", "userdef.reg" };
        private static readonly List<(Action Apply, string Text)> Changes = new();
        private static RegistryNode root;
        private static string loaded;
        private static Process running;
        private static DateTime endedAt;

        internal static IEnumerable<string> HiveNames => new[] { Classes, User, Machine, Users, Config };

        /// <summary>True if there are changes that Wine doesn't know yet.</summary>
        public static bool HasChanges => Changes.Count > 0;

        /// <summary>
        /// Tell that an installer has ended while other programs still run in the prefix. <paramref name="waiting"/> is
        /// a `wineserver -w`, which ends with the last of them.
        /// </summary>
        public static void ProgramsStillRun(Process waiting)
        {
            running = waiting;
            endedAt = DateTime.UtcNow;
        }

        /// <summary>The changes since the last call, as the text of a .reg file. Null if there are none.</summary>
        public static string TakeChanges()
        {
            if (Changes.Count == 0)
            {
                return null;
            }
            string text = "Windows Registry Editor Version 5.00\r\n\r\n" + string.Join("\r\n", Changes.Select(c => c.Text));
            Changes.Clear();
            return text;
        }

        private static string Prefix => System.Environment.GetEnvironmentVariable("NEODESK_WINEPREFIX");

        private static string State()
        {
            string prefix = Prefix;
            return string.IsNullOrEmpty(prefix) ? "" : prefix + string.Concat(Files.Select(name =>
            {
                var file = new FileInfo(Path.Combine(prefix, name));
                return file.Exists ? $"|{file.Length} {file.LastWriteTimeUtc.Ticks}" : "|";
            }));
        }

        private static void WaitUntilSaved()
        {
            if (running == null)
            {
                return;
            }
            var file = new FileInfo(Path.Combine(Prefix ?? "", Files[0]));
            while (!running.HasExited && DateTime.UtcNow - endedAt < SavedAfter && !(file.Exists && file.LastWriteTimeUtc > endedAt))
            {
                Thread.Sleep(250);
                file.Refresh();
            }
            running = null;
        }

        private static RegistryNode Root()
        {
            WaitUntilSaved();
            string state = State();
            if (root == null || state != loaded)
            {
                root = new RegistryNode("");
                foreach (string hive in HiveNames)
                {
                    root.Child(hive);
                }
                if (state.Length > 0)
                {
                    Read(Files[0], root.Child(Machine));
                    Read(Files[1], root.Child(User));
                    Read(Files[2], root.Child(Users).Child(".Default"));
                }
                loaded = state;
                foreach ((Action apply, _) in Changes.ToArray())
                {
                    apply();
                }
            }
            return root;
        }

        // ---- Wine's files -------------------------------------------------------------------------------------------

        private static void Read(string name, RegistryNode hive)
        {
            string path = Path.Combine(Prefix, name);
            if (!File.Exists(path))
            {
                return;
            }
            RegistryNode key = null;
            using var lines = new StreamReader(path, Encoding.Latin1);
            for (string line = lines.ReadLine(); line != null; line = lines.ReadLine())
            {
                if (line.StartsWith('['))
                {
                    int at = 1;
                    key = hive;
                    foreach (string part in KeyParts(line, ref at))
                    {
                        key = key.Child(part);
                    }
                }
                else if (key != null && (line.StartsWith('@') || line.StartsWith('"')))
                {
                    int at = 1;
                    string value = line[0] == '@' ? "" : Text(line, ref at, '"');
                    if (at >= line.Length || line[at] != '=')
                    {
                        continue;
                    }
                    string data = line[(at + 1)..];
                    while (data.EndsWith('\\') && !data.StartsWith('"') && !data.StartsWith("str("))
                    {
                        data = data[..^1] + (lines.ReadLine() ?? "").Trim();
                    }
                    key.Values[value] = Value(data);
                }
            }
        }

        private static List<string> KeyParts(string line, ref int at)
        {
            var parts = new List<string>();
            var part = new StringBuilder();
            while (at < line.Length && line[at] != ']')
            {
                if (line[at] == '\\' && at + 1 < line.Length && line[at + 1] == '\\')
                {
                    parts.Add(part.ToString());
                    part.Clear();
                    at += 2;
                }
                else
                {
                    Character(line, ref at, part);
                }
            }
            parts.Add(part.ToString());
            return parts;
        }

        private static string Text(string line, ref int at, char end)
        {
            var text = new StringBuilder();
            while (at < line.Length && line[at] != end)
            {
                Character(line, ref at, text);
            }
            at++;
            return text.ToString();
        }

        /// <summary>One character as Wine's server writes it: with C's escapes, octal, and hexadecimal numbers.</summary>
        private static void Character(string line, ref int at, StringBuilder text)
        {
            char c = line[at++];
            if (c != '\\' || at >= line.Length)
            {
                text.Append(c);
                return;
            }
            c = line[at++];
            int known = "abtnvfre".IndexOf(c);
            if (known >= 0)
            {
                text.Append("\a\b\t\n\v\f\r\u001b"[known]);
            }
            else if (c == 'x')
            {
                text.Append((char)Number(line, ref at, 16, 4));
            }
            else if (c is >= '0' and <= '7')
            {
                at--;
                text.Append((char)Number(line, ref at, 8, 3));
            }
            else
            {
                text.Append(c);
            }
        }

        private static int Number(string line, ref int at, int radix, int digits)
        {
            int number = 0;
            for (; digits > 0 && at < line.Length; digits--, at++)
            {
                int digit = Uri.IsHexDigit(line[at]) ? Convert.ToInt32(line[at].ToString(), 16) : radix;
                if (digit >= radix)
                {
                    break;
                }
                number = number * radix + digit;
            }
            return number;
        }

        private static RegistryValue Value(string data)
        {
            int at = 1;
            if (data.StartsWith('"'))
            {
                return new RegistryValue { Kind = RegistryValueKind.String, Data = Text(data, ref at, '"') };
            }
            Match typed = Regex.Match(data, @"^(str|hex)\(([0-9a-fA-F]+)\):");
            int kind = typed.Success ? Convert.ToInt32(typed.Groups[2].Value, 16) : (int)RegistryValueKind.Binary;
            if (typed.Success && typed.Groups[1].Value == "str")
            {
                at = typed.Length + 1;
                string text = Text(data, ref at, '"');
                return kind == (int)RegistryValueKind.MultiString
                    ? new RegistryValue { Kind = RegistryValueKind.MultiString, Data = Strings(text) }
                    : new RegistryValue { Kind = (RegistryValueKind)kind, Data = text };
            }
            if (data.StartsWith("dword:", StringComparison.Ordinal))
            {
                return new RegistryValue { Kind = RegistryValueKind.DWord, Data = Convert.ToInt32(data[6..], 16) };
            }
            byte[] bytes = data[(data.IndexOf(':') + 1)..].Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                .Select(part => Convert.ToByte(part, 16)).ToArray();
            object value = (RegistryValueKind)kind switch
            {
                RegistryValueKind.String or RegistryValueKind.ExpandString => Encoding.Unicode.GetString(bytes).TrimEnd('\0'),
                RegistryValueKind.MultiString => Strings(Encoding.Unicode.GetString(bytes)),
                RegistryValueKind.DWord when bytes.Length == 4 => BitConverter.ToInt32(bytes),
                RegistryValueKind.QWord when bytes.Length == 8 => BitConverter.ToInt64(bytes),
                _ when kind == RegLink => Encoding.Unicode.GetString(bytes).TrimEnd('\0'),
                _ => bytes,
            };
            return new RegistryValue { Kind = (RegistryValueKind)kind, Data = value };
        }

        private static string[] Strings(string text) => text.TrimEnd('\0') is { Length: > 0 } all ? all.Split('\0') : Array.Empty<string>();

        // ---- Keys ---------------------------------------------------------------------------------------------------

        /// <summary>The hive's long name and the names of the keys below it. Empty for the list of hives.</summary>
        internal static string[] Split(string path)
        {
            string[] parts = (path ?? "").Split(new[] { '\\', '/' }, StringSplitOptions.RemoveEmptyEntries);
            if (parts.Length > 0 && Hives.TryGetValue(parts[0].TrimEnd(':'), out string hive))
            {
                parts[0] = hive;
            }
            return parts;
        }

        /// <summary>Where the keys of a path lie. HKEY_CLASSES_ROOT shows the user's classes before those of the PC.</summary>
        private static IEnumerable<string[]> Places(string[] parts)
        {
            if (parts.Length == 0)
            {
                yield break;
            }
            IEnumerable<string> below = parts.Skip(1);
            if (parts[0] == Classes)
            {
                yield return new[] { User, "Software", "Classes" }.Concat(below).ToArray();
                yield return new[] { Machine, "Software", "Classes" }.Concat(below).ToArray();
            }
            else if (parts[0] == Config)
            {
                yield return new[] { Machine, "System", "CurrentControlSet", "Hardware Profiles", "Current" }.Concat(below).ToArray();
            }
            else if (parts[0] == Users && parts.Length > 1 && parts[1].Equals(WineUser, StringComparison.OrdinalIgnoreCase))
            {
                yield return new[] { User }.Concat(parts.Skip(2)).ToArray();
            }
            else
            {
                yield return parts;
            }
        }

        private static RegistryNode Walk(string[] parts, bool create, int links = 0)
        {
            RegistryNode node = Root();
            for (int i = 0; i < parts.Length; i++)
            {
                if (!node.Keys.TryGetValue(parts[i], out RegistryNode next))
                {
                    if (!create)
                    {
                        return null;
                    }
                    next = node.Child(parts[i]);
                }
                if (next.Values.TryGetValue("SymbolicLinkValue", out RegistryValue link) && (int)link.Kind == RegLink && links < 8)
                {
                    string target = Regex.Replace((string)link.Data, @"^\\Registry\\Machine", Machine, RegexOptions.IgnoreCase);
                    target = Regex.Replace(target, @"^\\Registry\\User\\" + WineUser, User, RegexOptions.IgnoreCase);
                    return Walk(Split(target).Concat(parts.Skip(i + 1)).ToArray(), create, links + 1);
                }
                node = next;
            }
            return node;
        }

        private static IEnumerable<RegistryNode> Nodes(string path)
        {
            string[] parts = Split(path);
            return Places(parts).Select(place => Walk(place, false)).Where(node => node != null);
        }

        internal static bool Exists(string path)
        {
            string[] parts = Split(path);
            return parts.Length == 0 || (parts.Length == 1 && Hives.ContainsKey(parts[0])) || Nodes(path).Any();
        }

        internal static IEnumerable<string> KeyNames(string path)
        {
            if (Split(path).Length == 0)
            {
                return HiveNames;
            }
            return Nodes(path).SelectMany(node => node.Keys.Values.Select(key => key.Name))
                .Distinct(StringComparer.OrdinalIgnoreCase).OrderBy(name => name, StringComparer.OrdinalIgnoreCase).ToList();
        }

        internal static IEnumerable<string> ValueNames(string path) =>
            Nodes(path).SelectMany(node => node.Values.Keys).Distinct(StringComparer.OrdinalIgnoreCase).ToList();

        internal static RegistryValue Find(string path, string name) =>
            Nodes(path).Select(node => node.Values.GetValueOrDefault(name)).FirstOrDefault(value => value != null);

        // ---- Changes ------------------------------------------------------------------------------------------------

        /// <summary>The one place to which a change goes: in HKEY_CLASSES_ROOT the PC's classes, unless the user has the key.</summary>
        private static string[] Place(string path)
        {
            List<string[]> places = Places(Split(path)).ToList();
            return places.FirstOrDefault(place => Walk(place, false) != null) ?? places.LastOrDefault()
                ?? throw new ArgumentException($"'{path}' isn't a key in the registry");
        }

        private static void Change(string text, Action apply)
        {
            Root();
            apply();
            Changes.Add((apply, text + "\r\n"));
        }

        private static string Full(string[] place) => string.Join('\\', place);

        internal static void Create(string path)
        {
            string[] place = Place(path);
            Change($"[{Full(place)}]", () => Walk(place, true));
        }

        internal static void Delete(string path)
        {
            foreach (string[] place in Places(Split(path)).Where(place => Walk(place, false) != null).ToList())
            {
                Change($"[-{Full(place)}]", () => Walk(place[..^1], false)?.Keys.Remove(place[^1]));
            }
        }

        internal static void Set(string path, string name, object data, RegistryValueKind? wanted)
        {
            string[] place = Place(path);
            RegistryValueKind kind = wanted ?? Walk(place, false)?.Values.GetValueOrDefault(name)?.Kind ?? KindOf(data);
            var value = new RegistryValue { Kind = kind, Data = Converted(data, kind) };
            Change($"[{Full(place)}]\r\n{NameText(name)}={DataText(value)}", () => Walk(place, true).Values[name] = value);
        }

        internal static void Remove(string path, string name)
        {
            foreach (string[] place in Places(Split(path)).Where(p => Walk(p, false)?.Values.ContainsKey(name) == true).ToList())
            {
                Change($"[{Full(place)}]\r\n{NameText(name)}=-", () => Walk(place, false)?.Values.Remove(name));
            }
        }

        internal static void Copy(string from, string to)
        {
            Create(to);
            foreach (string name in ValueNames(from))
            {
                RegistryValue value = Find(from, name);
                Set(to, name, value.Data, value.Kind);
            }
            foreach (string key in KeyNames(from))
            {
                Copy(from + '\\' + key, to + '\\' + key);
            }
        }

        private static object Plain(object data) => data is PSObject wrapped ? wrapped.BaseObject : data;

        private static RegistryValueKind KindOf(object data) => Plain(data) switch
        {
            int or uint or short or ushort or byte or bool => RegistryValueKind.DWord,
            long or ulong => RegistryValueKind.QWord,
            byte[] => RegistryValueKind.Binary,
            string[] => RegistryValueKind.MultiString,
            _ => RegistryValueKind.String,
        };

        private static object Converted(object data, RegistryValueKind kind)
        {
            data = Plain(data);
            switch (kind)
            {
                case RegistryValueKind.DWord:
                    long number = (long)LanguagePrimitives.ConvertTo(data ?? 0, typeof(long), CultureInfo.InvariantCulture);
                    return number is >= int.MinValue and <= uint.MaxValue
                        ? unchecked((int)number)
                        : throw new ArgumentException($"{number} doesn't fit into a DWORD");
                case RegistryValueKind.QWord:
                    return LanguagePrimitives.ConvertTo(data ?? 0L, typeof(long), CultureInfo.InvariantCulture);
                case RegistryValueKind.Binary:
                case RegistryValueKind.None:
                    return data == null ? Array.Empty<byte>() : LanguagePrimitives.ConvertTo(data, typeof(byte[]), CultureInfo.InvariantCulture);
                case RegistryValueKind.MultiString:
                    var strings = (string[])LanguagePrimitives.ConvertTo(data ?? Array.Empty<string>(), typeof(string[]), CultureInfo.InvariantCulture);
                    return strings.Select(WindowsText).ToArray();
                default:
                    return WindowsText((string)LanguagePrimitives.ConvertTo(data ?? "", typeof(string), CultureInfo.InvariantCulture));
            }
        }

        /// <summary>A text for Windows programs: a folder below drive_c, as scripts here see it, becomes one on C:.</summary>
        private static string WindowsText(string text)
        {
            string drive = System.Environment.GetEnvironmentVariable("NEODESK_DRIVE_C");
            return string.IsNullOrEmpty(drive) ? text : Regex.Replace(text, Regex.Escape(drive.TrimEnd('/')) + "(?=[/\\\\\"]|$)([^\"*?<>|]*)",
                found => "C:" + (found.Groups[1].Value is { Length: > 0 } rest ? rest.Replace('/', '\\') : "\\"));
        }

        private static string Quoted(string text) => '"' + text.Replace("\\", "\\\\").Replace("\"", "\\\"") + '"';

        private static string NameText(string name) => name.Length == 0 ? "@" : Quoted(name);

        private static string Hex(RegistryValueKind kind, byte[] bytes) =>
            $"hex({(int)kind:x}):" + string.Join(',', bytes.Select(part => part.ToString("x2", CultureInfo.InvariantCulture)));

        private static string DataText(RegistryValue value) => value.Data switch
        {
            string text when value.Kind == RegistryValueKind.String && !text.Any(char.IsControl) => Quoted(text),
            string text => Hex(value.Kind, Encoding.Unicode.GetBytes(text + '\0')),
            string[] texts => Hex(value.Kind, Encoding.Unicode.GetBytes(string.Concat(texts.Select(text => text + '\0')) + '\0')),
            int number => $"dword:{number:x8}",
            long number => Hex(value.Kind, BitConverter.GetBytes(number)),
            byte[] bytes => Hex(value.Kind, bytes),
            _ => throw new ArgumentException($"a value of the kind {value.Kind} can't be written"),
        };
    }

    /// <summary>A key with the members of Microsoft.Win32.RegistryKey that scripts use.</summary>
    public sealed class RegistryKey : IDisposable
    {
        internal RegistryKey(string path) { Name = string.Join('\\', WineRegistry.Split(path)); }

        public string Name { get; }
        public int SubKeyCount => WineRegistry.KeyNames(Name).Count();
        public int ValueCount => WineRegistry.ValueNames(Name).Count();
        public string[] GetSubKeyNames() => WineRegistry.KeyNames(Name).ToArray();
        public string[] GetValueNames() => WineRegistry.ValueNames(Name).ToArray();
        public object GetValue(string name) => GetValue(name, null);
        public object GetValue(string name, object fallback) => Registry.Shown(WineRegistry.Find(Name, name ?? ""), true) ?? fallback;
        public object GetValue(string name, object fallback, RegistryValueOptions options) =>
            Registry.Shown(WineRegistry.Find(Name, name ?? ""), options != RegistryValueOptions.DoNotExpandEnvironmentNames) ?? fallback;
        public RegistryValueKind GetValueKind(string name) =>
            WineRegistry.Find(Name, name ?? "")?.Kind ?? throw new IOException($"'{Name}' has no value '{name}'");
        public RegistryKey OpenSubKey(string name) => WineRegistry.Exists(Name + '\\' + name) ? new RegistryKey(Name + '\\' + name) : null;
        public RegistryKey OpenSubKey(string name, bool writable) => OpenSubKey(name);
        public RegistryKey CreateSubKey(string name)
        {
            WineRegistry.Create(Name + '\\' + name);
            return new RegistryKey(Name + '\\' + name);
        }
        public void SetValue(string name, object value) => WineRegistry.Set(Name, name ?? "", value, null);
        public void SetValue(string name, object value, RegistryValueKind kind) => WineRegistry.Set(Name, name ?? "", value, kind);
        public void DeleteValue(string name) => WineRegistry.Remove(Name, name ?? "");
        public void DeleteSubKeyTree(string name) => WineRegistry.Delete(Name + '\\' + name);
        public void Flush() { }
        public void Close() { }
        public void Dispose() { }
        public override string ToString() => Name;
    }

    /// <summary>[Microsoft.Win32.Registry]: the roots, and a value by the name of its key.</summary>
    public static class Registry
    {
        public static readonly RegistryKey LocalMachine = new("HKEY_LOCAL_MACHINE");
        public static readonly RegistryKey CurrentUser = new("HKEY_CURRENT_USER");
        public static readonly RegistryKey ClassesRoot = new("HKEY_CLASSES_ROOT");
        public static readonly RegistryKey Users = new("HKEY_USERS");
        public static readonly RegistryKey CurrentConfig = new("HKEY_CURRENT_CONFIG");

        public static object GetValue(string key, string name, object fallback) =>
            WineRegistry.Exists(key) ? new RegistryKey(key).GetValue(name, fallback) : null;
        public static void SetValue(string key, string name, object value) => WineRegistry.Set(key, name ?? "", value, null);
        public static void SetValue(string key, string name, object value, RegistryValueKind kind) =>
            WineRegistry.Set(key, name ?? "", value, kind);

        internal static object Shown(RegistryValue value, bool expand) =>
            value?.Kind == RegistryValueKind.ExpandString && expand && value.Data is string text
                ? Environment.ExpandEnvironmentVariables(text)
                : value?.Data;
    }

    /// <summary>The `-Type` of Set-ItemProperty.</summary>
    public sealed class RegistryTypeParameter
    {
        [Parameter(ValueFromPipelineByPropertyName = true)]
        public RegistryValueKind Type { get; set; } = RegistryValueKind.Unknown;
    }

    /// <summary>HKLM: and HKCU:, Registry::, and New-PSDrive -PSProvider Registry.</summary>
    [CmdletProvider("Registry", ProviderCapabilities.ShouldProcess)]
    public sealed class RegistryProvider : NavigationCmdletProvider, IPropertyCmdletProvider, IDynamicPropertyCmdletProvider
    {
        private const string Default = "(default)";

        private static string ValueName(string name) => Default.Equals(name, StringComparison.OrdinalIgnoreCase) ? "" : name ?? "";
        private static string ShownName(string name) => name.Length == 0 ? Default : name;
        private static RegistryValueKind? Kind(RegistryValueKind kind) => kind == RegistryValueKind.Unknown ? null : kind;

        private bool Has(string path)
        {
            if (WineRegistry.Exists(path))
            {
                return true;
            }
            WriteError(new ErrorRecord(new ItemNotFoundException($"Cannot find path '{path}' because it does not exist."),
                "PathNotFound", ErrorCategory.ObjectNotFound, path));
            return false;
        }

        private void Fail(string message, ErrorCategory category, string path) =>
            WriteError(new ErrorRecord(new PSArgumentException(message), "Registry", category, path));

        private void Write(string path)
        {
            var item = new PSObject(new RegistryKey(path));
            item.Properties.Add(new PSNoteProperty("Property", WineRegistry.ValueNames(path).Select(ShownName).ToArray()));
            WriteItemObject(item, path, true);
        }

        protected override Collection<PSDriveInfo> InitializeDefaultDrives() => new()
        {
            new PSDriveInfo("HKLM", ProviderInfo, "HKEY_LOCAL_MACHINE", "The PC's settings in the app's Wine prefix", null),
            new PSDriveInfo("HKCU", ProviderInfo, "HKEY_CURRENT_USER", "The user's settings in the app's Wine prefix", null),
        };

        protected override bool IsValidPath(string path) => WineRegistry.Split(path) is { } parts
            && (parts.Length == 0 || WineRegistry.HiveNames.Contains(parts[0]));
        protected override bool ItemExists(string path) => WineRegistry.Exists(path);
        protected override bool IsItemContainer(string path) => WineRegistry.Exists(path);
        protected override bool HasChildItems(string path) => WineRegistry.KeyNames(path).Any();

        protected override void GetItem(string path)
        {
            if (Has(path))
            {
                Write(path);
            }
        }

        protected override void GetChildItems(string path, bool recurse) => GetChildItems(path, recurse, uint.MaxValue);

        protected override void GetChildItems(string path, bool recurse, uint depth)
        {
            if (!Has(path))
            {
                return;
            }
            foreach (string name in WineRegistry.KeyNames(path))
            {
                if (Stopping)
                {
                    return;
                }
                string child = MakePath(path, name);
                Write(child);
                if (recurse && depth > 0)
                {
                    GetChildItems(child, true, depth - 1);
                }
            }
        }

        protected override void GetChildNames(string path, ReturnContainers returnContainers)
        {
            foreach (string name in WineRegistry.KeyNames(path))
            {
                WriteItemObject(name, MakePath(path, name), true);
            }
        }

        protected override void NewItem(string path, string itemTypeName, object newItemValue)
        {
            bool exists = WineRegistry.Exists(path);
            if (exists && !Force)
            {
                Fail("A key in this path already exists.", ErrorCategory.ResourceExists, path);
                return;
            }
            if (!Force && !WineRegistry.Exists(GetParentPath(path, "")))
            {
                Fail("The registry key at the specified path does not exist.", ErrorCategory.InvalidArgument, path);
                return;
            }
            if (!ShouldProcess(path, "New Item"))
            {
                return;
            }
            if (exists)
            {
                WineRegistry.Delete(path);
            }
            WineRegistry.Create(path);
            if (newItemValue != null)
            {
                // "Directory" and "Key" are also given as the type of a key
                bool isKind = Enum.TryParse(itemTypeName, true, out RegistryValueKind kind);
                WineRegistry.Set(path, "", newItemValue, isKind ? kind : null);
            }
            Write(path);
        }

        protected override void SetItem(string path, object value)
        {
            if (ShouldProcess(path, "Set Item"))
            {
                WineRegistry.Set(path, "", value, Kind((DynamicParameters as RegistryTypeParameter)?.Type ?? RegistryValueKind.Unknown));
                Write(path);
            }
        }

        protected override object SetItemDynamicParameters(string path, object value) => new RegistryTypeParameter();

        protected override void ClearItem(string path)
        {
            if (Has(path) && ShouldProcess(path, "Clear Item"))
            {
                foreach (string name in WineRegistry.ValueNames(path))
                {
                    WineRegistry.Remove(path, name);
                }
            }
        }

        protected override void RemoveItem(string path, bool recurse)
        {
            if (Has(path) && ShouldProcess(path, "Remove Item"))
            {
                WineRegistry.Delete(path);
            }
        }

        protected override void CopyItem(string path, string copyPath, bool recurse)
        {
            if (Has(path) && ShouldProcess(path, "Copy Item"))
            {
                string target = WineRegistry.Exists(copyPath) ? MakePath(copyPath, GetChildName(path)) : copyPath;
                WineRegistry.Copy(path, target);
                Write(target);
            }
        }

        protected override void MoveItem(string path, string destination)
        {
            if (Has(path) && ShouldProcess(path, "Move Item"))
            {
                string target = WineRegistry.Exists(destination) ? MakePath(destination, GetChildName(path)) : destination;
                WineRegistry.Copy(path, target);
                WineRegistry.Delete(path);
                Write(target);
            }
        }

        protected override void RenameItem(string path, string newName)
        {
            string target = MakePath(GetParentPath(path, ""), newName);
            if (WineRegistry.Exists(target))
            {
                Fail("A key in this path already exists.", ErrorCategory.ResourceExists, target);
            }
            else if (Has(path) && ShouldProcess(path, "Rename Item"))
            {
                WineRegistry.Copy(path, target);
                WineRegistry.Delete(path);
                Write(target);
            }
        }

        // ---- Values -------------------------------------------------------------------------------------------------

        private void WriteValues(string path, IEnumerable<string> names)
        {
            var result = new PSObject();
            foreach (string name in names)
            {
                result.Properties.Add(new PSNoteProperty(ShownName(name), Registry.Shown(WineRegistry.Find(path, name), true)));
            }
            if (result.Properties.Any())
            {
                WritePropertyObject(result, path);
            }
        }

        public void GetProperty(string path, Collection<string> names)
        {
            if (!Has(path))
            {
                return;
            }
            List<string> all = WineRegistry.ValueNames(path).ToList();
            if (names == null || names.Count == 0)
            {
                WriteValues(path, all);
                return;
            }
            var found = new List<string>();
            foreach (string wanted in names)
            {
                var pattern = new WildcardPattern(ValueName(wanted), WildcardOptions.IgnoreCase);
                List<string> matching = all.Where(name => pattern.IsMatch(name) && !found.Contains(name)).ToList();
                found.AddRange(matching);
                if (matching.Count == 0 && !WildcardPattern.ContainsWildcardCharacters(wanted))
                {
                    Fail($"Property {wanted} does not exist at path {path}.", ErrorCategory.InvalidArgument, path);
                }
            }
            WriteValues(path, found);
        }

        public void SetProperty(string path, PSObject values)
        {
            if (!Has(path))
            {
                return;
            }
            RegistryValueKind? kind = Kind((DynamicParameters as RegistryTypeParameter)?.Type ?? RegistryValueKind.Unknown);
            foreach (PSPropertyInfo value in values.Properties)
            {
                if (ShouldProcess($"{path} {value.Name}", "Set Property"))
                {
                    WineRegistry.Set(path, ValueName(value.Name), value.Value, kind);
                    WriteValues(path, new[] { ValueName(value.Name) });
                }
            }
        }

        public void ClearProperty(string path, Collection<string> names)
        {
            foreach (string name in Has(path) ? names.Select(ValueName).ToList() : new List<string>())
            {
                if (WineRegistry.Find(path, name) is { } value && ShouldProcess($"{path} {name}", "Clear Property"))
                {
                    WineRegistry.Set(path, name, null, value.Kind);
                }
            }
        }

        public void NewProperty(string path, string name, string type, object value)
        {
            if (!Has(path))
            {
                return;
            }
            if (WineRegistry.Find(path, ValueName(name)) != null && !Force)
            {
                Fail("The property already exists.", ErrorCategory.ResourceExists, path);
                return;
            }
            RegistryValueKind kind = RegistryValueKind.Unknown;
            if (!string.IsNullOrEmpty(type) && !Enum.TryParse(type, true, out kind))
            {
                Fail($"'{type}' isn't a type of values in the registry.", ErrorCategory.InvalidArgument, path);
                return;
            }
            if (ShouldProcess($"{path} {name}", "New Property"))
            {
                WineRegistry.Remove(path, ValueName(name));
                WineRegistry.Set(path, ValueName(name), value, Kind(kind));
                WriteValues(path, new[] { ValueName(name) });
            }
        }

        public void RemoveProperty(string path, string name)
        {
            if (!Has(path))
            {
                return;
            }
            var pattern = new WildcardPattern(ValueName(name), WildcardOptions.IgnoreCase);
            List<string> matching = WineRegistry.ValueNames(path).Where(pattern.IsMatch).ToList();
            if (matching.Count == 0 && !WildcardPattern.ContainsWildcardCharacters(name))
            {
                Fail($"Property {name} does not exist at path {path}.", ErrorCategory.InvalidArgument, path);
            }
            foreach (string found in matching)
            {
                if (ShouldProcess($"{path} {found}", "Remove Property"))
                {
                    WineRegistry.Remove(path, found);
                }
            }
        }

        public void CopyProperty(string path, string name, string destination, string newName)
        {
            if (!Has(path) || !Has(destination))
            {
                return;
            }
            if (WineRegistry.Find(path, ValueName(name)) is not { } value)
            {
                Fail($"Property {name} does not exist at path {path}.", ErrorCategory.InvalidArgument, path);
            }
            else if (ShouldProcess($"{path} {name}", "Copy Property"))
            {
                WineRegistry.Set(destination, ValueName(newName), value.Data, value.Kind);
            }
        }

        public void MoveProperty(string path, string name, string destination, string newName)
        {
            CopyProperty(path, name, destination, newName);
            if (WineRegistry.Find(destination, ValueName(newName)) != null)
            {
                WineRegistry.Remove(path, ValueName(name));
            }
        }

        public void RenameProperty(string path, string name, string newName) => MoveProperty(path, name, path, newName);

        public object SetPropertyDynamicParameters(string path, PSObject value) => new RegistryTypeParameter();
        public object GetPropertyDynamicParameters(string path, Collection<string> names) => null;
        public object ClearPropertyDynamicParameters(string path, Collection<string> names) => null;
        public object NewPropertyDynamicParameters(string path, string name, string type, object value) => null;
        public object RemovePropertyDynamicParameters(string path, string name) => null;
        public object RenamePropertyDynamicParameters(string path, string name, string newName) => null;
        public object CopyPropertyDynamicParameters(string path, string name, string destination, string newName) => null;
        public object MovePropertyDynamicParameters(string path, string name, string destination, string newName) => null;
    }

    /// <summary>[Environment] as scripts for Windows expect it.</summary>
    public static class Environment
    {
        private const string MachineVariables = @"HKEY_LOCAL_MACHINE\System\CurrentControlSet\Control\Session Manager\Environment";
        private const string UserVariables = @"HKEY_CURRENT_USER\Environment";
        private const string StartMenu = "Microsoft/Windows/Start Menu";

        private static string Drive => System.Environment.GetEnvironmentVariable("NEODESK_DRIVE_C") ?? "";
        private static string Profile => System.Environment.GetEnvironmentVariable("USERPROFILE") ?? Path.Combine(Drive, "users", UserName);

        public static string GetFolderPath(System.Environment.SpecialFolder folder) => folder switch
        {
            System.Environment.SpecialFolder.Desktop or System.Environment.SpecialFolder.DesktopDirectory => Path.Combine(Profile, "Desktop"),
            System.Environment.SpecialFolder.Personal => Path.Combine(Profile, "Documents"),
            System.Environment.SpecialFolder.MyMusic => Path.Combine(Profile, "Music"),
            System.Environment.SpecialFolder.MyPictures => Path.Combine(Profile, "Pictures"),
            System.Environment.SpecialFolder.MyVideos => Path.Combine(Profile, "Videos"),
            System.Environment.SpecialFolder.Favorites => Path.Combine(Profile, "Favorites"),
            System.Environment.SpecialFolder.UserProfile => Profile,
            System.Environment.SpecialFolder.ApplicationData => Path.Combine(Profile, "AppData/Roaming"),
            System.Environment.SpecialFolder.LocalApplicationData => Path.Combine(Profile, "AppData/Local"),
            System.Environment.SpecialFolder.StartMenu => Path.Combine(Profile, "AppData/Roaming", StartMenu),
            System.Environment.SpecialFolder.Programs => Path.Combine(Profile, "AppData/Roaming", StartMenu, "Programs"),
            System.Environment.SpecialFolder.Startup => Path.Combine(Profile, "AppData/Roaming", StartMenu, "Programs/Startup"),
            System.Environment.SpecialFolder.SendTo => Path.Combine(Profile, "AppData/Roaming/Microsoft/Windows/SendTo"),
            System.Environment.SpecialFolder.Templates => Path.Combine(Profile, "AppData/Roaming/Microsoft/Windows/Templates"),
            System.Environment.SpecialFolder.Recent => Path.Combine(Profile, "AppData/Roaming/Microsoft/Windows/Recent"),
            System.Environment.SpecialFolder.CommonApplicationData => Path.Combine(Drive, "ProgramData"),
            System.Environment.SpecialFolder.CommonStartMenu => Path.Combine(Drive, "ProgramData", StartMenu),
            System.Environment.SpecialFolder.CommonPrograms => Path.Combine(Drive, "ProgramData", StartMenu, "Programs"),
            System.Environment.SpecialFolder.CommonStartup => Path.Combine(Drive, "ProgramData", StartMenu, "Programs/Startup"),
            System.Environment.SpecialFolder.CommonTemplates => Path.Combine(Drive, "ProgramData/Microsoft/Windows/Templates"),
            System.Environment.SpecialFolder.CommonDesktopDirectory => Path.Combine(Drive, "users/Public/Desktop"),
            System.Environment.SpecialFolder.CommonDocuments => Path.Combine(Drive, "users/Public/Documents"),
            System.Environment.SpecialFolder.CommonMusic => Path.Combine(Drive, "users/Public/Music"),
            System.Environment.SpecialFolder.CommonPictures => Path.Combine(Drive, "users/Public/Pictures"),
            System.Environment.SpecialFolder.CommonVideos => Path.Combine(Drive, "users/Public/Videos"),
            System.Environment.SpecialFolder.ProgramFiles => Path.Combine(Drive, "Program Files"),
            System.Environment.SpecialFolder.ProgramFilesX86 => Path.Combine(Drive, "Program Files (x86)"),
            System.Environment.SpecialFolder.CommonProgramFiles => Path.Combine(Drive, "Program Files/Common Files"),
            System.Environment.SpecialFolder.CommonProgramFilesX86 => Path.Combine(Drive, "Program Files (x86)/Common Files"),
            System.Environment.SpecialFolder.Windows => Path.Combine(Drive, "windows"),
            System.Environment.SpecialFolder.System => Path.Combine(Drive, "windows/system32"),
            System.Environment.SpecialFolder.SystemX86 => Path.Combine(Drive, "windows/syswow64"),
            System.Environment.SpecialFolder.Fonts => Path.Combine(Drive, "windows/Fonts"),
            _ => "",
        };
        public static string GetFolderPath(System.Environment.SpecialFolder folder, System.Environment.SpecialFolderOption option)
        {
            string path = GetFolderPath(folder);
            if (option == System.Environment.SpecialFolderOption.Create && path.Length > 0)
            {
                Directory.CreateDirectory(path);
            }
            return path;
        }

        private static string Variables(EnvironmentVariableTarget target) =>
            target == EnvironmentVariableTarget.Machine ? MachineVariables : UserVariables;

        public static string GetEnvironmentVariable(string name) => System.Environment.GetEnvironmentVariable(name);
        public static string GetEnvironmentVariable(string name, EnvironmentVariableTarget target) =>
            target == EnvironmentVariableTarget.Process
                ? System.Environment.GetEnvironmentVariable(name)
                : Registry.GetValue(Variables(target), name, null)?.ToString();
        public static System.Collections.IDictionary GetEnvironmentVariables() => System.Environment.GetEnvironmentVariables();
        public static System.Collections.IDictionary GetEnvironmentVariables(EnvironmentVariableTarget target)
        {
            if (target == EnvironmentVariableTarget.Process)
            {
                return System.Environment.GetEnvironmentVariables();
            }
            return WineRegistry.ValueNames(Variables(target)).ToDictionary(name => name, name => GetEnvironmentVariable(name, target));
        }
        public static void SetEnvironmentVariable(string name, string value) => System.Environment.SetEnvironmentVariable(name, value);
        public static void SetEnvironmentVariable(string name, string value, EnvironmentVariableTarget target)
        {
            if (target == EnvironmentVariableTarget.Process)
            {
                System.Environment.SetEnvironmentVariable(name, value);
            }
            else if (string.IsNullOrEmpty(value))
            {
                WineRegistry.Remove(Variables(target), name);
            }
            else
            {
                WineRegistry.Set(Variables(target), name, value, value.Contains('%') ? RegistryValueKind.ExpandString : null);
            }
        }
        public static string ExpandEnvironmentVariables(string text) => System.Environment.ExpandEnvironmentVariables(text);

        /// <summary>The version that Windows programs in the prefix see.</summary>
        public static OperatingSystem OSVersion
        {
            get
            {
                object Current(string name) => Registry.GetValue(@"HKEY_LOCAL_MACHINE\Software\Microsoft\Windows NT\CurrentVersion", name, null);
                int build = int.TryParse(Current("CurrentBuild")?.ToString(), out int number) ? number : 19045;
                int major = Current("CurrentMajorVersionNumber") as int? ?? 10;
                int minor = Current("CurrentMinorVersionNumber") as int? ?? 0;
                return new OperatingSystem(PlatformID.Win32NT, new Version(major, minor, build, 0));
            }
        }

        public static string SystemDirectory => GetFolderPath(System.Environment.SpecialFolder.System);
        public static bool Is64BitOperatingSystem => true;
        public static bool Is64BitProcess => true;
        public static bool UserInteractive => true;
        public static string MachineName => System.Environment.MachineName;
        public static string UserDomainName => System.Environment.MachineName;
        public static string UserName => System.Environment.UserName;
        // Not "\r\n": PowerShell takes its own texts apart with this, and its error messages would stay empty.
        public static string NewLine => System.Environment.NewLine;
        public static Version Version => System.Environment.Version;
        public static int ProcessorCount => System.Environment.ProcessorCount;
        public static int ProcessId => System.Environment.ProcessId;
        public static int TickCount => System.Environment.TickCount;
        public static long TickCount64 => System.Environment.TickCount64;
        public static string CommandLine => System.Environment.CommandLine;
        public static string StackTrace => System.Environment.StackTrace;
        public static int ExitCode { get => System.Environment.ExitCode; set => System.Environment.ExitCode = value; }
        public static string CurrentDirectory
        {
            get => System.Environment.CurrentDirectory;
            set => System.Environment.CurrentDirectory = value;
        }
        public static string[] GetCommandLineArgs() => System.Environment.GetCommandLineArgs();
        public static string[] GetLogicalDrives() => new[] { "C:\\" };
        public static void Exit(int code) => System.Environment.Exit(code);
    }
}
