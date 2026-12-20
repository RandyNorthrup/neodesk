// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Screen recording: `wf-recorder` records, and `ffmpeg` mixes in the microphone when both sounds are chosen.
//!
//! Why programs and not this process: a recording is a video encoder (the `FFmpeg` libraries) fed by screencopy for as
//! long as it runs; `wf-recorder` is exactly that, on the same protocol, and installed. It records one sound source
//! (`PipeWire`'s `PulseAudio` server: the default output's monitor for the system's sound, the default input for the
//! microphone); for both, `ffmpeg` records the microphone beside it and mixes it into the video's sound when the
//! recording stops, the video copied as it is. Each program gets SIGINT if this process dies, so a recording is
//! finished and saved, never left running.
//!
//! While recording, `$XDG_RUNTIME_DIR/neodesk-recording.json` holds its start; the bar shows the time from it.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use wait_timeout::ChildExt;

use super::pixels::Area;

const RECORDER: &str = "wf-recorder";
const FFMPEG: &str = "ffmpeg";
/// `PulseAudio`'s names for the default output's sound and the default input (PipeWire's server knows them).
const SYSTEM_SOUND: &str = "@DEFAULT_MONITOR@";
const MICROPHONE: &str = "@DEFAULT_SOURCE@";
/// A program asked to stop that has not after this is killed (its file may then be unfinished).
const STOP_TIMEOUT: Duration = Duration::from_secs(15);
/// The mix of the two sounds may take this long for a long recording.
const MIX_TIMEOUT: Duration = Duration::from_secs(600);
/// A recorder that ends within this of starting did not start (no output, a bad region).
pub const START_CHECK: Duration = Duration::from_millis(400);

/// What a recording records.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A whole output, by name.
    Output(String),
    /// A part of the layout, logical pixels.
    Area(Area),
}

/// What a recording hears (`[screenshots] sound`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sound {
    /// Nothing.
    None,
    /// The sound the computer plays.
    System,
    /// The microphone.
    Microphone,
    /// Both, mixed.
    Both,
}

impl Sound {
    /// The sound `[screenshots] sound` names (None for a value the config does not allow).
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Some(match name {
            "none" => Self::None,
            "system" => Self::System,
            "microphone" => Self::Microphone,
            "both" => Self::Both,
            _ => return None,
        })
    }

    /// Its name in the config.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::System => "system",
            Self::Microphone => "microphone",
            Self::Both => "both",
        }
    }
}

/// The recorder's arguments: `target` into `path`, with the sound `sound` asks it for.
#[must_use]
pub fn recorder_args(path: &Path, target: &Target, sound: Sound) -> Vec<String> {
    let mut args = vec!["-y".to_owned(), "-f".to_owned(), path.to_string_lossy().into_owned()];
    match target {
        Target::Output(name) => args.extend(["-o".to_owned(), name.clone()]),
        Target::Area(area) => args.extend(["-g".to_owned(), geometry(area)]),
    }
    match sound {
        Sound::None => {}
        Sound::System | Sound::Both => args.push(format!("--audio={SYSTEM_SOUND}")),
        Sound::Microphone => args.push(format!("--audio={MICROPHONE}")),
    }
    args
}

/// A region as wf-recorder (and slurp) write it: `x,y WxH` in whole logical pixels, covering the area.
#[must_use]
pub fn geometry(area: &Area) -> String {
    let (x0, y0) = (area.x.floor(), area.y.floor());
    let (x1, y1) = ((area.x + area.width).ceil(), (area.y + area.height).ceil());
    format!("{x0},{y0} {}x{}", x1 - x0, y1 - y0)
}

/// `ffmpeg`'s arguments to record the microphone into `path`.
#[must_use]
pub fn microphone_args(path: &Path) -> Vec<String> {
    let mut args: Vec<String> =
        ["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-f", "pulse", "-i", MICROPHONE, "-c:a", "flac"]
            .iter()
            .map(|s| (*s).to_owned())
            .collect();
    args.push(path.to_string_lossy().into_owned());
    args
}

/// `ffmpeg`'s arguments to mix the microphone (`microphone`) into the video's sound (`video`), into `path`: the
/// video copied, the two sounds mixed as long as the video.
#[must_use]
pub fn mix_args(video: &Path, microphone: &Path, path: &Path) -> Vec<String> {
    let text = |p: &Path| p.to_string_lossy().into_owned();
    let mut args: Vec<String> =
        ["-nostdin", "-hide_banner", "-loglevel", "error", "-y", "-i"].iter().map(|s| (*s).to_owned()).collect();
    args.extend([text(video), "-i".to_owned(), text(microphone)]);
    args.extend(
        [
            "-filter_complex",
            "[0:a][1:a]amix=inputs=2:duration=first:normalize=0[a]",
            "-map",
            "0:v",
            "-map",
            "[a]",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
        ]
        .iter()
        .map(|s| (*s).to_owned()),
    );
    args.push(text(path));
    args
}

/// A recording under way.
pub struct Recording {
    recorder: Child,
    microphone: Option<Child>,
    /// The video file it makes.
    pub path: PathBuf,
    video: PathBuf,
    sound: PathBuf,
    state: Option<PathBuf>,
}

/// Start `program` with `args`, quiet, and stopped (SIGINT: it finishes its file) if this process dies.
fn start(program: &str, args: &[String]) -> std::io::Result<Child> {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    stop_with_this_process(&mut command);
    command.spawn()
}

#[allow(unsafe_code)] // one call between fork and exec; see the comment there
fn stop_with_this_process(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    // SAFETY: the closure runs in the child between fork and exec and only calls prctl(2), which is
    // async-signal-safe, allocates nothing and takes no lock. The signal goes when the thread that started the child
    // ends: recordings are started on GTK's main thread, which lives as long as the process.
    unsafe {
        command.pre_exec(|| nix::sys::prctl::set_pdeathsig(Signal::SIGINT).map_err(std::io::Error::from));
    }
}

impl Recording {
    /// Start recording `target` with `sound` into `path` (in the Screenshots folder); `state` is the file that says
    /// a recording is under way (None: none is written).
    ///
    /// Whether it started is known only once it has run a moment: ask [`Recording::ended`] after [`START_CHECK`].
    ///
    /// # Errors
    /// A program could not be started.
    pub fn start(path: PathBuf, target: &Target, sound: Sound, state: Option<PathBuf>) -> Result<Self, String> {
        let folder = path.parent().map_or_default(Path::to_path_buf);
        std::fs::create_dir_all(&folder).map_err(|err| format!("cannot make {}: {err}", folder.display()))?;
        let name = path.file_name().map_or_default(|n| n.to_string_lossy().into_owned());
        let both = sound == Sound::Both;
        // with both sounds, the recorder's file is a part made into the video when it stops
        let video = if both { folder.join(format!(".{name}.video.mp4")) } else { path.clone() };
        let sound_file = folder.join(format!(".{name}.microphone.mka"));
        let mut recorder = start(RECORDER, &recorder_args(&video, target, sound))
            .map_err(|err| format!("cannot start {RECORDER}: {err}"))?;
        let microphone = if both {
            match start(FFMPEG, &microphone_args(&sound_file)) {
                Ok(child) => Some(child),
                Err(err) => {
                    finish(&mut recorder);
                    let _ = std::fs::remove_file(&video);
                    return Err(format!("cannot start {FFMPEG} for the microphone: {err}"));
                }
            }
        } else {
            None
        };
        let recording = Self { recorder, microphone, path, video, sound: sound_file, state };
        recording.write_state();
        Ok(recording)
    }

    /// How the recorder ended, if it has (it could not record: no such output, a region off the screen).
    pub fn ended(&mut self) -> Option<String> {
        match self.recorder.try_wait() {
            Ok(Some(status)) => Some(status.to_string()),
            Ok(None) => None,
            Err(err) => Some(err.to_string()),
        }
    }

    fn write_state(&self) {
        let Some(state) = &self.state else { return };
        let started = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64());
        let text = serde_json::json!({"started": started, "path": self.path}).to_string();
        if let Err(err) = neodesk_core::paths::write_atomic(state, &text) {
            crate::screenshot::warn(&format!("the bar will not show the recording: {err}"));
        }
    }

    /// Stop: the bar's indicator goes at once; the programs finish their files. Blocking (the files are finished and,
    /// with both sounds, mixed): call [`Recording::finish`] off the main loop.
    pub fn stop(&self) {
        if let Some(state) = &self.state {
            let _ = std::fs::remove_file(state); // already gone: nothing shows it
        }
        for child in std::iter::once(&self.recorder).chain(self.microphone.as_ref()) {
            if let Ok(pid) = i32::try_from(child.id()) {
                let _ = kill(Pid::from_raw(pid), Signal::SIGINT); // it may have ended by itself
            }
        }
    }

    /// Wait for the programs to finish their files (and mix the sounds); the video's path.
    ///
    /// # Errors
    /// The recorder failed or left no video.
    pub fn finish(mut self) -> Result<PathBuf, String> {
        let recorded = finish(&mut self.recorder);
        if let Some(microphone) = self.microphone.as_mut() {
            finish(microphone);
        }
        let made = if self.microphone.is_some() {
            let mixed = Command::new(FFMPEG)
                .args(mix_args(&self.video, &self.sound, &self.path))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|err| format!("cannot start {FFMPEG} to mix the sound: {err}"))
                .and_then(|mut child| {
                    let status = child.wait_timeout(MIX_TIMEOUT).map_err(|err| err.to_string())?;
                    if status.is_none() {
                        let _ = child.kill();
                        let _ = child.wait();
                    }
                    status
                        .filter(std::process::ExitStatus::success)
                        .map(|_| ())
                        .ok_or_else(|| "the sound could not be mixed".to_owned())
                });
            match mixed {
                Ok(()) => {
                    let _ = std::fs::remove_file(&self.video);
                    let _ = std::fs::remove_file(&self.sound);
                    Ok(())
                }
                Err(problem) => {
                    // the recording is kept, with the system's sound only
                    let kept = std::fs::rename(&self.video, &self.path).map_err(|err| err.to_string());
                    let _ = std::fs::remove_file(&self.sound);
                    kept.and(Err(format!("{problem}; the recording is saved without the microphone")))
                }
            }
        } else {
            Ok(())
        };
        let has_video = std::fs::metadata(&self.path).is_ok_and(|m| m.len() > 0);
        match (recorded, made) {
            (_, Err(problem)) if has_video => {
                crate::screenshot::warn(&problem);
                Ok(self.path.clone())
            }
            (_, Err(problem)) => Err(problem),
            (_, Ok(())) if has_video => Ok(self.path.clone()),
            (status, Ok(())) => Err(format!("{RECORDER} saved nothing ({status})")),
        }
    }
}

/// Wait for `child` to end after SIGINT, killing it after [`STOP_TIMEOUT`]; how it ended.
fn finish(child: &mut Child) -> String {
    if let Ok(pid) = i32::try_from(child.id()) {
        let _ = kill(Pid::from_raw(pid), Signal::SIGINT);
    }
    if let Ok(Some(status)) = child.wait_timeout(STOP_TIMEOUT) {
        return status.to_string();
    }
    let _ = child.kill();
    let _ = child.wait();
    "killed: it did not stop".to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recorder_records_the_target_with_the_chosen_sound() {
        let path = Path::new("/p/Screen Recording 2026-11-23 at 10.00.00.mp4");
        let screen = Target::Output("eDP-1".to_owned());
        assert_eq!(
            recorder_args(path, &screen, Sound::None),
            ["-y", "-f", "/p/Screen Recording 2026-11-23 at 10.00.00.mp4", "-o", "eDP-1"]
        );
        assert_eq!(recorder_args(path, &screen, Sound::System).last().unwrap(), "--audio=@DEFAULT_MONITOR@");
        assert_eq!(recorder_args(path, &screen, Sound::Microphone).last().unwrap(), "--audio=@DEFAULT_SOURCE@");
        assert_eq!(recorder_args(path, &screen, Sound::Both).last().unwrap(), "--audio=@DEFAULT_MONITOR@");
        let area = Target::Area(Area { x: 10.5, y: 20.0, width: 100.0, height: 50.25 });
        assert_eq!(&recorder_args(path, &area, Sound::None)[3..], ["-g", "10,20 101x51"], "whole pixels covering it");
    }

    #[test]
    fn both_sounds_record_the_microphone_beside_and_mix_it_in_with_the_video_copied() {
        let microphone = microphone_args(Path::new("/p/m.mka"));
        assert_eq!(
            microphone[microphone.len() - 7..],
            ["-f", "pulse", "-i", "@DEFAULT_SOURCE@", "-c:a", "flac", "/p/m.mka"]
        );
        let mix = mix_args(Path::new("/p/v.mp4"), Path::new("/p/m.mka"), Path::new("/p/out.mp4"));
        let joined = mix.join(" ");
        assert!(joined.contains("-i /p/v.mp4 -i /p/m.mka"), "{joined}");
        assert!(joined.contains("amix=inputs=2:duration=first"), "{joined}");
        assert!(joined.contains("-map 0:v -map [a] -c:v copy"), "{joined}");
        assert!(joined.ends_with("/p/out.mp4"));
    }

    #[test]
    fn sounds_are_named_as_the_config_names_them() {
        for sound in [Sound::None, Sound::System, Sound::Microphone, Sound::Both] {
            assert_eq!(Sound::named(sound.name()), Some(sound));
        }
        assert_eq!(Sound::named("loud"), None);
    }
}
