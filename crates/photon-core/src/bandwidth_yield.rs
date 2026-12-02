//! Gaming and voice/video call bandwidth yield detector with a cross-platform OS boundary.
//!
//! On Linux, scans `/proc` for active games, Proton/Wine game sessions, dedicated voice/video
//! call clients, or communication apps while an ALSA/PipeWire capture stream is active.
//! On Windows and other platforms, cleanly gated stubs are provided for future native integration.

use serde::{Deserialize, Serialize};

/// Default bandwidth cap applied while bandwidth yield is active (1 MiB/s).
pub const DEFAULT_BANDWIDTH_YIELD_LIMIT_BPS: u64 = 1_048_576;

/// Category of foreground activity that triggered bandwidth yield.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum YieldTriggerKind {
    /// Active game or Wine/Proton/Steam runtime session.
    Game,
    /// Active voice or video call.
    VoiceCall,
    /// User-configured custom process name.
    Custom,
}

/// Details of the process that triggered bandwidth yield.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct YieldTrigger {
    /// Category of the detected activity.
    pub kind: YieldTriggerKind,
    /// Matched process name (trimmed for display).
    pub process_name: String,
}

/// Live runtime status of Gaming / Call Bandwidth Yield.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BandwidthYieldStatus {
    /// Whether bandwidth yield is currently throttling the global speed cap.
    pub active: bool,
    /// Whether bandwidth yield is enabled in settings.
    pub enabled: bool,
    /// Active trigger details when `active` is `true`.
    pub trigger: Option<YieldTrigger>,
    /// Effective global speed cap currently applied in bytes/sec (`0` = unlimited).
    pub effective_limit_bps: u64,
    /// User's saved global speed cap in bytes/sec (`0` = unlimited), restored when yield ends.
    pub saved_limit_bps: u64,
}

/// Platform-agnostic activity detector boundary (mockable in tests).
pub trait ActivityDetector: Send + Sync {
    /// Checks whether a game, voice/video call, or custom process is currently active.
    fn detect(&self, custom_processes: &[String]) -> Option<YieldTrigger>;
}

/// Native OS activity detector with cleanly gated platform implementations.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemActivityDetector;

impl ActivityDetector for SystemActivityDetector {
    fn detect(&self, custom_processes: &[String]) -> Option<YieldTrigger> {
        detect_system_activity(custom_processes)
    }
}

/// Known native game or game-runtime process names (lowercased exact or prefix match).
const GAME_PROCESS_NAMES: &[&str] = &[
    "gamescope",
    "cs2",
    "dota2",
    "hl2_linux",
    "factorio",
    "valheim.x86_64",
    "cyberpunk2077.exe",
    "eldenring.exe",
    "bg3.exe",
    "bg3_dx11.exe",
    "overwatch.exe",
    "valorant.exe",
    "rocketleague.exe",
    "apex_legends",
    "wine64-preloader",
    "wine-preloader",
    "reaper",
];

/// Known dedicated voice/video call apps that indicate an active call when running.
const DEDICATED_CALL_PROCESS_NAMES: &[&str] = &[
    "zoom",
    "zoom.real",
    "mumble",
    "ts3client_linux",
    "ts3client_linux_amd64",
    "teams-for-linux",
    "jitsi-meet",
    "webex",
];

/// Always-on chat apps that only trigger yield when an audio capture stream (microphone) is active.
const MIC_GATED_CALL_PROCESS_NAMES: &[&str] = &[
    "discord",
    "vesktop",
    "webcord",
    "armcord",
    "slack",
    "element-desktop",
    "skypeforlinux",
];

/// Pure matching logic over `(comm, cmdline)` process entries, custom process patterns, and mic state.
#[must_use]
pub fn match_process_entries(
    entries: &[(String, String)],
    custom_processes: &[String],
    mic_active: bool,
) -> Option<YieldTrigger> {
    let custom_normalized: Vec<String> = custom_processes
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();

    // 1. User-specified custom processes always take priority.
    if !custom_normalized.is_empty() {
        for (comm, cmdline) in entries {
            let comm_lc = comm.to_ascii_lowercase();
            let cmd_lc = cmdline.to_ascii_lowercase();
            for pattern in &custom_normalized {
                if comm_lc == *pattern || comm_lc.contains(pattern) || cmd_lc.contains(pattern) {
                    return Some(YieldTrigger {
                        kind: YieldTriggerKind::Custom,
                        process_name: comm.clone(),
                    });
                }
            }
        }
    }

    // 2. Games and Steam/Proton/Wine sessions.
    for (comm, cmdline) in entries {
        let comm_lc = comm.to_ascii_lowercase();
        let cmd_lc = cmdline.to_ascii_lowercase();

        if GAME_PROCESS_NAMES.iter().any(|&g| comm_lc == g) {
            return Some(YieldTrigger {
                kind: YieldTriggerKind::Game,
                process_name: display_game_name(comm, cmdline),
            });
        }

        if cmd_lc.contains("steamapps/common/") || cmd_lc.contains("/proton/") {
            // Skip background steam client helpers; only trigger on actual game binaries.
            if !comm_lc.starts_with("steamwebhelper") && comm_lc != "steam" {
                return Some(YieldTrigger {
                    kind: YieldTriggerKind::Game,
                    process_name: display_game_name(comm, cmdline),
                });
            }
        }
    }

    // 3. Dedicated voice/video call apps.
    for (comm, _) in entries {
        let comm_lc = comm.to_ascii_lowercase();
        if DEDICATED_CALL_PROCESS_NAMES.iter().any(|&c| comm_lc == c) {
            return Some(YieldTrigger {
                kind: YieldTriggerKind::VoiceCall,
                process_name: comm.clone(),
            });
        }
    }

    // 4. Always-on chat apps (Discord/Vesktop/Slack/etc.) when microphone capture is active.
    if mic_active {
        for (comm, _) in entries {
            let comm_lc = comm.to_ascii_lowercase();
            if MIC_GATED_CALL_PROCESS_NAMES
                .iter()
                .any(|&c| comm_lc == c || comm_lc.starts_with(c))
            {
                return Some(YieldTrigger {
                    kind: YieldTriggerKind::VoiceCall,
                    process_name: comm.clone(),
                });
            }
        }
    }

    None
}

fn display_game_name(comm: &str, cmdline: &str) -> String {
    // Try to extract a clean `.exe` basename from Wine/Proton command lines.
    for token in cmdline.split_whitespace() {
        let trimmed = token.trim_matches('"').trim_matches('\'');
        if trimmed.to_ascii_lowercase().ends_with(".exe")
            && let Some(base) = trimmed.rsplit(['/', '\\']).next()
            && !base.is_empty()
        {
            return base.to_owned();
        }
    }
    comm.to_owned()
}

#[cfg(target_os = "linux")]
fn detect_system_activity(custom_processes: &[String]) -> Option<YieldTrigger> {
    let entries = read_linux_proc_entries();
    let mic_active = is_linux_mic_capture_active();
    match_process_entries(&entries, custom_processes, mic_active)
}

#[cfg(target_os = "linux")]
fn read_linux_proc_entries() -> Vec<(String, String)> {
    let Ok(proc_dir) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for entry in proc_dir.flatten() {
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        if !name_str.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let pid_path = entry.path();
        let Ok(comm_raw) = std::fs::read_to_string(pid_path.join("comm")) else {
            continue;
        };
        let comm = comm_raw.trim().to_owned();
        if comm.is_empty() {
            continue;
        }
        let cmdline = std::fs::read(pid_path.join("cmdline"))
            .map(|bytes| {
                bytes
                    .split(|&b| b == 0)
                    .filter(|part| !part.is_empty())
                    .map(|part| String::from_utf8_lossy(part).into_owned())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .unwrap_or_default();
        entries.push((comm, cmdline));
    }
    entries
}

#[cfg(target_os = "linux")]
fn is_linux_mic_capture_active() -> bool {
    let Ok(cards) = std::fs::read_dir("/proc/asound") else {
        return false;
    };
    for card in cards.flatten() {
        let card_name = card.file_name();
        if !card_name.to_string_lossy().starts_with("card") {
            continue;
        }
        let Ok(pcms) = std::fs::read_dir(card.path()) else {
            continue;
        };
        for pcm in pcms.flatten() {
            let pcm_name = pcm.file_name().to_string_lossy().into_owned();
            // Capture PCM devices end with 'c' (e.g. pcm0c).
            if !pcm_name.starts_with("pcm") || !pcm_name.ends_with('c') {
                continue;
            }
            let Ok(subs) = std::fs::read_dir(pcm.path()) else {
                continue;
            };
            for sub in subs.flatten() {
                if !sub.file_name().to_string_lossy().starts_with("sub") {
                    continue;
                }
                if let Ok(status) = std::fs::read_to_string(sub.path().join("status"))
                    && status.contains("state: RUNNING")
                {
                    return true;
                }
            }
        }
    }
    false
}

#[cfg(target_os = "windows")]
fn detect_system_activity(_custom_processes: &[String]) -> Option<YieldTrigger> {
    // TODO(windows): Query active processes via CreateToolhelp32Snapshot and fullscreen/DND state
    // via SHQueryUserNotificationState, then delegate to `match_process_entries`.
    None
}

#[cfg(not(any(target_os = "linux", target_os = "windows")))]
fn detect_system_activity(_custom_processes: &[String]) -> Option<YieldTrigger> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_native_game_and_proton_exe_name() {
        let entries = vec![
            ("bash".to_owned(), "/bin/bash".to_owned()),
            (
                "wine64-preloader".to_owned(),
                "/home/u/.steam/steam/steamapps/common/EldenRing/Game/eldenring.exe".to_owned(),
            ),
        ];
        let trigger = match_process_entries(&entries, &[], false).expect("game trigger");
        assert_eq!(trigger.kind, YieldTriggerKind::Game);
        assert_eq!(trigger.process_name, "eldenring.exe");
    }

    #[test]
    fn ignores_idle_discord_without_mic_and_triggers_when_mic_active() {
        let entries = vec![("Discord".to_owned(), "/usr/bin/discord".to_owned())];
        assert!(match_process_entries(&entries, &[], false).is_none());

        let trigger = match_process_entries(&entries, &[], true).expect("call trigger");
        assert_eq!(trigger.kind, YieldTriggerKind::VoiceCall);
        assert_eq!(trigger.process_name, "Discord");
    }

    #[test]
    fn detects_dedicated_call_and_custom_process_priority() {
        let entries = vec![
            ("zoom".to_owned(), "/opt/zoom/zoom".to_owned()),
            ("obs".to_owned(), "/usr/bin/obs".to_owned()),
        ];

        let custom = match_process_entries(&entries, &["obs".to_owned()], false).expect("custom");
        assert_eq!(custom.kind, YieldTriggerKind::Custom);
        assert_eq!(custom.process_name, "obs");

        let call = match_process_entries(&entries, &[], false).expect("zoom");
        assert_eq!(call.kind, YieldTriggerKind::VoiceCall);
        assert_eq!(call.process_name, "zoom");
    }
}
