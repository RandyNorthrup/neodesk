// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Privileged block-device imaging and cloning operations for `neodesk-helper`:
//! - `image-write <source_image_file> <target_block_dev>` — write/flash a disk image onto a non-system disk or partition
//! - `image-create <source_block_dev> <output_image_file>` — create a raw `.img` backup from a drive or partition
//! - `disk-clone <source_block_dev> <target_block_dev>` — clone a drive or partition directly onto another non-system disk
//!
//! Every target block device is strictly validated against `/proc/self/mountinfo`, `/proc/swaps`, and `/sys/dev/block`
//! so the running OS system disk can never be overwritten, and overlapping source/target devices are always refused.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant};

use crate::{Environment, HelperError};

const CHUNK_BYTES: usize = 4 * 1024 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(200);
const SECTOR_BYTES: u64 = 512;
const PARTPROBE: &str = "/usr/bin/partprobe";
const UDEVADM: &str = "/usr/bin/udevadm";
const UMOUNT: &str = "/usr/bin/umount";
const CHOWN: &str = "/usr/bin/chown";

const SYSTEM_MOUNTS: &[&str] =
    &["/", "/boot", "/boot/efi", "/efi", "/home", "/usr", "/var", "/etc", "/opt", "/srv", "/root"];

const FORBIDDEN_OUTPUT_PREFIXES: &[&str] = &["/dev", "/proc", "/sys", "/boot", "/efi", "/etc", "/usr", "/lib", "/bin"];

#[derive(Debug, Clone)]
struct MountEntry {
    dev: (u64, u64),
    mount_point: PathBuf,
}

fn split_dev(rdev: u64) -> (u64, u64) {
    let major = ((rdev >> 8) & 0xfff) | ((rdev >> 32) & !0xfff);
    let minor = (rdev & 0xff) | ((rdev >> 12) & !0xff);
    (major, minor)
}

fn unescape_mount_field(field: &str) -> String {
    field.replace("\\040", " ").replace("\\011", "\t").replace("\\012", "\n").replace("\\134", "\\")
}

fn parse_mountinfo(text: &str) -> Vec<MountEntry> {
    text.lines()
        .filter_map(|line| {
            let (before, _) = line.split_once(" - ")?;
            let cols: Vec<&str> = before.split(' ').collect();
            let (maj, min) = cols.get(2)?.split_once(':')?;
            let dev = (maj.parse().ok()?, min.parse().ok()?);
            let mp = PathBuf::from(unescape_mount_field(cols.get(4)?));
            Some(MountEntry { dev, mount_point: mp })
        })
        .collect()
}

fn read_mountinfo() -> Vec<MountEntry> {
    fs::read_to_string("/proc/self/mountinfo").map_or_default(|t| parse_mountinfo(&t))
}

fn read_swap_devices() -> Vec<PathBuf> {
    let Ok(text) = fs::read_to_string("/proc/swaps") else {
        return Vec::new();
    };
    text.lines()
        .skip(1)
        .filter_map(|line| line.split_whitespace().next())
        .filter(|dev| dev.starts_with("/dev/"))
        .map(PathBuf::from)
        .collect()
}

fn sysfs_block_node(dev: (u64, u64)) -> Option<PathBuf> {
    fs::canonicalize(format!("/sys/dev/block/{}:{}", dev.0, dev.1)).ok()
}

/// Collect the canonical sysfs whole-disk node(s) underlying `dev` (walking partitions and dm/md `slaves/`).
fn underlying_disks_for_dev(dev: (u64, u64)) -> BTreeSet<PathBuf> {
    let mut disks = BTreeSet::new();
    let mut visited = BTreeSet::new();
    let Some(start) = sysfs_block_node(dev) else {
        return disks;
    };
    let mut stack = vec![start];
    while let Some(node) = stack.pop() {
        if !visited.insert(node.clone()) {
            continue;
        }
        let mut descended = false;
        if node.join("partition").is_file()
            && let Some(parent) = node.parent()
            && let Ok(parent_canon) = fs::canonicalize(parent)
        {
            stack.push(parent_canon);
            descended = true;
        }
        if let Ok(entries) = fs::read_dir(node.join("slaves")) {
            for entry in entries.flatten() {
                if let Ok(slave) = fs::canonicalize(entry.path()) {
                    stack.push(slave);
                    descended = true;
                }
            }
        }
        if !descended {
            disks.insert(node);
        }
    }
    disks
}

/// Collect the set of sysfs block nodes that belong to `dev` or its direct/transitive slaves & whole disk.
fn node_and_ancestors(dev: (u64, u64)) -> BTreeSet<PathBuf> {
    let mut set = BTreeSet::new();
    if let Some(node) = sysfs_block_node(dev) {
        set.insert(node);
    }
    set.extend(underlying_disks_for_dev(dev));
    set
}

fn system_disk_nodes() -> BTreeSet<PathBuf> {
    let mut disks = BTreeSet::new();
    for entry in read_mountinfo() {
        let is_sys = SYSTEM_MOUNTS.iter().any(|s| entry.mount_point == Path::new(s));
        if is_sys {
            disks.extend(underlying_disks_for_dev(entry.dev));
        }
    }
    for swap_dev in read_swap_devices() {
        if let Ok(meta) = fs::metadata(&swap_dev)
            && meta.file_type().is_block_device()
        {
            disks.extend(underlying_disks_for_dev(split_dev(meta.rdev())));
        }
    }
    disks
}

fn is_dev_on_system_disk(dev: (u64, u64)) -> bool {
    let sys_disks = system_disk_nodes();
    if sys_disks.is_empty() {
        return true; // fail closed if /proc/self/mountinfo cannot be inspected
    }
    let dev_disks = underlying_disks_for_dev(dev);
    if dev_disks.is_empty() {
        return true; // fail closed if sysfs topology is unknown
    }
    dev_disks.iter().any(|d| sys_disks.contains(d))
}

fn devices_overlap(a: (u64, u64), b: (u64, u64)) -> bool {
    if a == b {
        return true;
    }
    let a_node = sysfs_block_node(a);
    let b_node = sysfs_block_node(b);
    let a_anc = node_and_ancestors(a);
    let b_anc = node_and_ancestors(b);
    if let Some(ref an) = a_node
        && b_anc.contains(an)
    {
        return true;
    }
    if let Some(ref bn) = b_node
        && a_anc.contains(bn)
    {
        return true;
    }
    false
}

fn has_traversal_or_control(raw: &str) -> bool {
    if raw.is_empty() || raw.bytes().any(|b| b == 0 || b == b'\n' || b == b'\r') {
        return true;
    }
    Path::new(raw).components().any(|c| matches!(c, Component::ParentDir))
}

fn validate_block_device(raw: &str) -> Result<(PathBuf, (u64, u64)), HelperError> {
    if has_traversal_or_control(raw) || !raw.starts_with("/dev/") {
        return Err(HelperError::Refused(format!("invalid block device path {raw:?}")));
    }
    let canon = fs::canonicalize(raw)
        .map_err(|err| HelperError::Refused(format!("block device {raw:?} not accessible: {err}")))?;
    if !canon.starts_with("/dev/") {
        return Err(HelperError::Refused(format!("device {raw:?} resolves outside /dev")));
    }
    let meta =
        fs::metadata(&canon).map_err(|err| HelperError::Refused(format!("cannot stat block device {raw:?}: {err}")))?;
    if !meta.file_type().is_block_device() {
        return Err(HelperError::Refused(format!("{raw:?} is not a block device")));
    }
    Ok((canon, split_dev(meta.rdev())))
}

fn block_device_size(dev_path: &Path, dev_id: (u64, u64)) -> Result<u64, HelperError> {
    if let Ok(sectors_text) = fs::read_to_string(format!("/sys/dev/block/{}:{}/size", dev_id.0, dev_id.1))
        && let Ok(sectors) = sectors_text.trim().parse::<u64>()
        && sectors > 0
    {
        return Ok(sectors.saturating_mul(SECTOR_BYTES));
    }
    let mut file = File::open(dev_path)?;
    file.seek(SeekFrom::End(0)).map_err(HelperError::from)
}

fn validate_source_image(raw: &str) -> Result<(PathBuf, u64, (u64, u64)), HelperError> {
    if has_traversal_or_control(raw) || !raw.starts_with('/') {
        return Err(HelperError::Refused(format!("invalid image path {raw:?}")));
    }
    let canon = fs::canonicalize(raw)
        .map_err(|err| HelperError::Refused(format!("image file {raw:?} not accessible: {err}")))?;
    let meta = fs::metadata(&canon)?;
    if !meta.is_file() {
        return Err(HelperError::Refused(format!("image path {raw:?} is not a regular file")));
    }
    if meta.len() == 0 {
        return Err(HelperError::Refused(format!("image file {raw:?} is empty")));
    }
    Ok((canon, meta.len(), split_dev(meta.dev())))
}

fn validate_output_image(raw: &str) -> Result<(PathBuf, PathBuf, (u64, u64)), HelperError> {
    if has_traversal_or_control(raw) || !raw.starts_with('/') {
        return Err(HelperError::Refused(format!("invalid output image path {raw:?}")));
    }
    let path = Path::new(raw);
    let Some(parent) = path.parent() else {
        return Err(HelperError::Refused(format!("output path {raw:?} has no parent directory")));
    };
    let Some(file_name) = path.file_name() else {
        return Err(HelperError::Refused(format!("output path {raw:?} has no file name")));
    };
    let parent_canon = fs::canonicalize(parent)
        .map_err(|err| HelperError::Refused(format!("output folder {} does not exist: {err}", parent.display())))?;
    for forbidden in FORBIDDEN_OUTPUT_PREFIXES {
        let pref = Path::new(forbidden);
        if parent_canon == pref || parent_canon.starts_with(pref) {
            return Err(HelperError::Refused(format!(
                "refusing to write disk image into system directory {}",
                parent_canon.display()
            )));
        }
    }
    let parent_meta = fs::metadata(&parent_canon)?;
    if !parent_meta.is_dir() {
        return Err(HelperError::Refused(format!("{} is not a directory", parent_canon.display())));
    }
    let out_path = parent_canon.join(file_name);
    if out_path.exists() {
        let meta = fs::symlink_metadata(&out_path)?;
        if meta.file_type().is_symlink() || meta.is_dir() || meta.file_type().is_block_device() {
            return Err(HelperError::Refused(format!(
                "refusing to overwrite non-regular destination {}",
                out_path.display()
            )));
        }
    }
    Ok((out_path, parent_canon, split_dev(parent_meta.dev())))
}

fn unmount_target_mounts(target_dev: (u64, u64), env: &mut Environment<'_>) -> Result<(), HelperError> {
    let mut to_unmount: Vec<PathBuf> =
        read_mountinfo().into_iter().filter(|m| devices_overlap(m.dev, target_dev)).map(|m| m.mount_point).collect();
    // Unmount deepest paths first.
    to_unmount.sort_by_key(|a| std::cmp::Reverse(a.as_os_str().len()));
    to_unmount.dedup();
    for mp in to_unmount {
        if SYSTEM_MOUNTS.iter().any(|s| mp == Path::new(s)) {
            return Err(HelperError::Refused(format!("refusing to unmount system mount point {}", mp.display())));
        }
        let mp_str = mp.to_string_lossy();
        let rc = (env.run)(&[UMOUNT, "--", &mp_str]);
        if rc != 0 {
            return Err(HelperError::Failed(format!(
                "target partition mounted at {} is busy and could not be unmounted",
                mp.display()
            )));
        }
    }
    Ok(())
}

fn emit_progress(out: &mut dyn Write, done: u64, total: u64, elapsed: Duration, finished: bool) {
    #[allow(clippy::cast_precision_loss)]
    let pct = if total > 0 { ((done as f64 / total as f64) * 100.0).clamp(0.0, 100.0) } else { 100.0 };
    #[allow(clippy::cast_precision_loss)]
    let secs = elapsed.as_secs_f64().max(0.001);
    #[allow(clippy::cast_precision_loss)]
    let mb_s = (done as f64 / (1024.0 * 1024.0)) / secs;
    let _ = if finished {
        writeln!(
            out,
            "{{\"done\":true,\"bytes_done\":{done},\"bytes_total\":{total},\"percent\":100.0,\"mb_per_sec\":{mb_s:.1}}}"
        )
    } else {
        writeln!(
            out,
            "{{\"done\":false,\"bytes_done\":{done},\"bytes_total\":{total},\"percent\":{pct:.1},\"mb_per_sec\":{mb_s:.1}}}"
        )
    };
    let _ = out.flush();
}

/// Stream `total_bytes` from `reader` to `writer` in 4 MiB chunks with periodic JSON progress lines.
fn stream_copy(
    reader: &mut impl Read,
    writer: &mut impl Write,
    total_bytes: u64,
    progress_out: &mut dyn Write,
) -> io::Result<u64> {
    let mut buf = vec![0_u8; CHUNK_BYTES];
    let mut copied: u64 = 0;
    let started = Instant::now();
    let mut last_emit = Instant::now();

    emit_progress(progress_out, 0, total_bytes, Duration::ZERO, false);

    while copied < total_bytes {
        let want = usize::try_from(total_bytes - copied).unwrap_or(CHUNK_BYTES).min(CHUNK_BYTES);
        let n = match reader.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(err) if err.kind() == ErrorKind::Interrupted => continue,
            Err(err) => return Err(err),
        };
        writer.write_all(&buf[..n])?;
        copied = copied.saturating_add(n as u64);
        if last_emit.elapsed() >= PROGRESS_INTERVAL {
            emit_progress(progress_out, copied, total_bytes, started.elapsed(), false);
            last_emit = Instant::now();
        }
    }
    writer.flush()?;
    Ok(copied)
}

fn refresh_partition_table(target_path: &Path, env: &mut Environment<'_>) {
    let target_str = target_path.to_string_lossy();
    let _ = (env.run)(&[PARTPROBE, "--", &target_str]);
    let _ = (env.run)(&[UDEVADM, "settle", "--timeout=5"]);
}

fn chown_to_pkexec_caller(path: &Path, env: &mut Environment<'_>) {
    let uid = std::env::var("PKEXEC_UID").ok().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    let gid = std::env::var("PKEXEC_GID").ok().filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    if let Some(u) = uid {
        let owner = match gid {
            Some(g) => format!("{u}:{g}"),
            None => format!("{u}:{u}"),
        };
        let path_str = path.to_string_lossy();
        let _ = (env.run)(&[CHOWN, &owner, "--", &path_str]);
    }
}

/// Write/flash a disk image file (`source_image`) directly onto a non-system block device (`target_dev`).
pub(crate) fn image_write(source_image: &str, target_dev: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (img_path, img_size, img_fs_dev) = validate_source_image(source_image)?;
    let (dst_path, dst_dev) = validate_block_device(target_dev)?;

    if is_dev_on_system_disk(dst_dev) {
        return Err(HelperError::Refused(format!("refusing to write onto system disk {}", dst_path.display())));
    }
    if devices_overlap(img_fs_dev, dst_dev) {
        return Err(HelperError::Refused(
            "refusing to write a disk image onto the same disk that holds the image file".to_owned(),
        ));
    }
    let dst_size = block_device_size(&dst_path, dst_dev)?;
    if dst_size < img_size {
        return Err(HelperError::Refused(format!(
            "target {} ({dst_size} bytes) is smaller than image {} ({img_size} bytes)",
            dst_path.display(),
            img_path.display()
        )));
    }

    unmount_target_mounts(dst_dev, env)?;

    let mut src = File::open(&img_path)?;
    let mut dst = OpenOptions::new().write(true).open(&dst_path)?;
    let started = Instant::now();
    let mut stdout = io::stdout();
    let copied = stream_copy(&mut src, &mut dst, img_size, &mut stdout)?;
    dst.sync_all()?;
    drop(dst);
    refresh_partition_table(&dst_path, env);
    emit_progress(&mut stdout, copied, img_size, started.elapsed(), true);
    Ok(())
}

/// Create a raw `.img` backup file (`output_image`) from a block device (`source_dev`).
pub(crate) fn image_create(source_dev: &str, output_image: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (src_path, src_dev) = validate_block_device(source_dev)?;
    let (out_path, out_dir, out_fs_dev) = validate_output_image(output_image)?;

    if devices_overlap(src_dev, out_fs_dev) {
        return Err(HelperError::Refused("cannot save a drive image onto the same drive being imaged".to_owned()));
    }

    let src_size = block_device_size(&src_path, src_dev)?;
    if src_size == 0 {
        return Err(HelperError::Refused(format!("source device {} reports 0 bytes", src_path.display())));
    }

    if let Ok(stat) = rustix::fs::statvfs(&out_dir) {
        let unit = if stat.f_frsize > 0 { stat.f_frsize } else { stat.f_bsize };
        let avail = stat.f_bavail.saturating_mul(unit);
        if avail < src_size {
            return Err(HelperError::Refused(format!(
                "not enough free space in {} ({avail} bytes available, {src_size} bytes required)",
                out_dir.display()
            )));
        }
    }

    let mut src = File::open(&src_path)?;
    let mut dst = OpenOptions::new().create(true).truncate(true).write(true).open(&out_path)?;
    let started = Instant::now();
    let mut stdout = io::stdout();
    let copied = stream_copy(&mut src, &mut dst, src_size, &mut stdout)?;
    dst.sync_all()?;
    drop(dst);
    let _ = fs::set_permissions(&out_path, fs::Permissions::from_mode(0o644));
    chown_to_pkexec_caller(&out_path, env);
    emit_progress(&mut stdout, copied, src_size, started.elapsed(), true);
    Ok(())
}

/// Clone a source block device (`source_dev`) directly onto a non-system target block device (`target_dev`).
pub(crate) fn disk_clone(source_dev: &str, target_dev: &str, env: &mut Environment<'_>) -> Result<(), HelperError> {
    let (src_path, src_dev) = validate_block_device(source_dev)?;
    let (dst_path, dst_dev) = validate_block_device(target_dev)?;

    if devices_overlap(src_dev, dst_dev) {
        return Err(HelperError::Refused(format!(
            "refusing to clone {} onto overlapping device {}",
            src_path.display(),
            dst_path.display()
        )));
    }
    if is_dev_on_system_disk(dst_dev) {
        return Err(HelperError::Refused(format!("refusing to clone onto system disk {}", dst_path.display())));
    }

    let src_size = block_device_size(&src_path, src_dev)?;
    let dst_size = block_device_size(&dst_path, dst_dev)?;
    if src_size == 0 {
        return Err(HelperError::Refused(format!("source device {} reports 0 bytes", src_path.display())));
    }
    if dst_size < src_size {
        return Err(HelperError::Refused(format!(
            "target {} ({dst_size} bytes) is smaller than source {} ({src_size} bytes)",
            dst_path.display(),
            src_path.display()
        )));
    }

    unmount_target_mounts(dst_dev, env)?;

    let mut src = File::open(&src_path)?;
    let mut dst = OpenOptions::new().write(true).open(&dst_path)?;
    let started = Instant::now();
    let mut stdout = io::stdout();
    let copied = stream_copy(&mut src, &mut dst, src_size, &mut stdout)?;
    dst.sync_all()?;
    drop(dst);
    refresh_partition_table(&dst_path, env);
    emit_progress(&mut stdout, copied, src_size, started.elapsed(), true);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_traversal_non_dev_and_system_output_paths() {
        assert!(matches!(validate_block_device("/tmp/not-a-dev"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_block_device("/dev/../etc/passwd"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_block_device("/dev/null"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_output_image("/etc/evil.img"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_output_image("/dev/sda"), Err(HelperError::Refused(_))));
        assert!(matches!(validate_output_image("/tmp/../etc/evil.img"), Err(HelperError::Refused(_))));
    }

    #[test]
    fn root_device_is_always_recognized_as_system_disk() {
        let root = read_mountinfo().into_iter().rev().find(|m| m.mount_point == Path::new("/"));
        if let Some(root_entry) = root
            && sysfs_block_node(root_entry.dev).is_some()
        {
            assert!(is_dev_on_system_disk(root_entry.dev));
        }
    }

    #[test]
    fn stream_copy_preserves_exact_bytes_and_emits_progress() {
        let payload: Vec<u8> = (0_usize..(5 * 1024 * 1024 + 137)).map(|i| u8::try_from(i % 251).unwrap()).collect();
        let mut reader = io::Cursor::new(&payload);
        let mut writer = Vec::new();
        let mut progress = Vec::new();

        let copied = stream_copy(&mut reader, &mut writer, payload.len() as u64, &mut progress).expect("copy");
        assert_eq!(copied, payload.len() as u64);
        assert_eq!(writer, payload);

        let lines = String::from_utf8(progress).expect("utf8");
        assert!(lines.contains("\"bytes_total\":"));
    }
}
