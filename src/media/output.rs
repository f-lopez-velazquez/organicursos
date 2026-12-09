//! Where the sound goes after the player hands it over, and how long it takes to be heard.
//!
//! The player's clock counts the samples given to the sound card, but what reaches the ears now
//! was handed over a while ago: buffers in the sound server and, with Bluetooth headphones or a
//! soundbar, the codec and the radio link add 100–300 ms. Without a correction the picture
//! runs ahead of the voice — lips move first, words come later.
//!
//! This module finds out which output is in use and how late it is:
//!
//! * Linux (PipeWire / PulseAudio): `pactl` tells which sink our stream plays to, whether it is
//!   Bluetooth, which codec it uses and the latency the server itself reports.
//! * Windows / macOS: the name of the default output device is the only thing available without
//!   platform APIs, so only devices that say "Bluetooth" are recognised; the manual correction,
//!   remembered per device, covers the rest.
//!
//! Over-correcting is worse than under-correcting (a voice that comes *before* the lips is
//! noticed from ~45 ms, one that comes after only from ~125 ms), so every estimate leans low.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use parking_lot::{Condvar, Mutex};
use serde_json::Value;

/// Most the automatic part will ever hold the picture back.
const MAX_AUTO_MS: i32 = 1500;
/// Wired outputs report small figures; anything above this is not latency but noise.
const MAX_WIRED_MS: u32 = 120;
/// Without a known codec, a Bluetooth link is assumed to be at least this slow.
const UNKNOWN_BLUETOOTH_MS: i32 = 130;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutputKind {
    Bluetooth,
    /// Speakers, wired headphones, HDMI… (anything that is not Bluetooth).
    Other,
}

/// The output the sound is going to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputInfo {
    /// Stable identity used to remember a manual correction (`bt:AA:BB:…`, `sink:<name>`,
    /// `dev:<name>`). It does not change when the codec does.
    pub key: String,
    /// What to call it in front of a person ("WH-1000XM4", "Audio Interno").
    pub label: String,
    pub kind: OutputKind,
    /// Bluetooth audio codec, when the sound server says which ("aac", "sbc_xq"…).
    pub codec: Option<String>,
    /// Latency the sound server reports for our stream, in milliseconds.
    pub reported_ms: Option<u32>,
    /// What is compensated automatically, in milliseconds (0 = nothing known).
    pub auto_ms: i32,
}

impl OutputInfo {
    /// "Bluetooth · SBC-XQ", for the line under the device name.
    pub fn transport_label(&self) -> String {
        match (self.kind, self.codec.as_deref()) {
            (OutputKind::Bluetooth, Some(codec)) => format!("Bluetooth · {}", codec_name(codec)),
            (OutputKind::Bluetooth, None) => "Bluetooth".to_string(),
            (OutputKind::Other, _) => "Cable o altavoces".to_string(),
        }
    }
}

/// A person-friendly codec name.
pub fn codec_name(codec: &str) -> String {
    match normalized_codec(codec).as_str() {
        "sbc" => "SBC".into(),
        "sbc_xq" => "SBC-XQ".into(),
        "aac" => "AAC".into(),
        "aptx" => "aptX".into(),
        "aptx_hd" => "aptX HD".into(),
        "aptx_ll" => "aptX LL".into(),
        "aptx_adaptive" => "aptX Adaptive".into(),
        "ldac" => "LDAC".into(),
        "lc3" => "LC3".into(),
        "lc3plus" => "LC3plus".into(),
        "msbc" => "mSBC".into(),
        "cvsd" => "CVSD".into(),
        "faststream" => "FastStream".into(),
        other => other.replace('_', " ").to_uppercase(),
    }
}

fn normalized_codec(codec: &str) -> String {
    codec.trim().to_lowercase().replace(['-', ' '], "_")
}

/// The least a Bluetooth link with this codec is late, end to end. Deliberately low: it is the
/// floor under what the sound server reports, which usually leaves out the headphones' own
/// buffer.
pub fn bluetooth_floor_ms(codec: Option<&str>) -> i32 {
    let Some(codec) = codec else {
        return UNKNOWN_BLUETOOTH_MS;
    };
    match normalized_codec(codec).as_str() {
        "sbc" | "sbc_xq" => 150,
        "aac" => 140,
        "aptx" => 110,
        "aptx_hd" => 130,
        "aptx_ll" => 40,
        "aptx_adaptive" => 90,
        "ldac" => 180,
        "lc3" | "lc3plus" => 70,
        "faststream" => 60,
        // Phone-call profiles trade quality for a short delay.
        "msbc" | "cvsd" => 50,
        _ => UNKNOWN_BLUETOOTH_MS,
    }
}

/// How much to hold the picture back for an output, given what the sound server reported.
pub fn estimate_ms(kind: OutputKind, codec: Option<&str>, reported_ms: Option<u32>) -> i32 {
    match kind {
        OutputKind::Bluetooth => {
            let reported = reported_ms.map_or(0, |ms| ms.min(MAX_AUTO_MS as u32) as i32);
            reported.max(bluetooth_floor_ms(codec)).min(MAX_AUTO_MS)
        }
        OutputKind::Other => reported_ms.map_or(0, |ms| ms.min(MAX_WIRED_MS) as i32),
    }
}

// ── Reading the sound server (Linux) ──────────────────────────────────────────────────────

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key)?.as_str().filter(|s| !s.is_empty())
}

fn prop<'a>(item: &'a Value, key: &str) -> Option<&'a str> {
    text(item.get("properties")?, key)
}

fn looks_like_mac(candidate: &str) -> bool {
    candidate.len() == 17
        && candidate
            .split(':')
            .all(|part| part.len() == 2 && part.chars().all(|c| c.is_ascii_hexdigit()))
}

/// `bluez_output.68_52_10_7A_75_49.1` → `68:52:10:7A:75:49`.
fn mac_from_sink_name(name: &str) -> Option<String> {
    name.split('.')
        .map(|token| token.replace('_', ":").to_uppercase())
        .find(|token| looks_like_mac(token))
}

fn is_bluetooth_sink(sink: &Value) -> bool {
    prop(sink, "device.bus") == Some("bluetooth")
        || prop(sink, "device.api").is_some_and(|api| api.starts_with("bluez"))
        || text(sink, "name").is_some_and(|name| name.starts_with("bluez_"))
}

fn sink_codec(sink: &Value) -> Option<String> {
    ["api.bluez5.codec", "bluetooth.codec", "bluez5.codec"]
        .iter()
        .find_map(|key| prop(sink, key))
        .map(str::to_string)
        .or_else(|| {
            // Phone-call profiles do not always name a codec but are far quicker than music ones.
            let profile = prop(sink, "api.bluez5.profile").or_else(|| prop(sink, "bluetooth.protocol"))?;
            let profile = profile.to_lowercase();
            (profile.contains("headset") || profile.contains("hfp") || profile.contains("hsp"))
                .then(|| "msbc".to_string())
        })
}

fn describe_sink(sink: &Value, reported_ms: Option<u32>) -> Option<OutputInfo> {
    let name = text(sink, "name")?;
    let label = prop(sink, "device.alias")
        .or_else(|| prop(sink, "bluez.alias"))
        .or_else(|| prop(sink, "device.description"))
        .or_else(|| text(sink, "description").filter(|d| *d != "(null)"))
        .unwrap_or(name)
        .to_string();
    if !is_bluetooth_sink(sink) {
        return Some(OutputInfo {
            key: format!("sink:{name}"),
            label,
            kind: OutputKind::Other,
            codec: None,
            reported_ms,
            auto_ms: estimate_ms(OutputKind::Other, None, reported_ms),
        });
    }
    let address = prop(sink, "api.bluez5.address")
        .filter(|a| looks_like_mac(&a.to_uppercase()))
        .or_else(|| prop(sink, "device.string").filter(|a| looks_like_mac(&a.to_uppercase())))
        .map(str::to_uppercase)
        .or_else(|| mac_from_sink_name(name));
    let codec = sink_codec(sink);
    Some(OutputInfo {
        key: address.map_or_else(|| format!("sink:{name}"), |mac| format!("bt:{mac}")),
        label,
        kind: OutputKind::Bluetooth,
        auto_ms: estimate_ms(OutputKind::Bluetooth, codec.as_deref(), reported_ms),
        codec,
        reported_ms,
    })
}

/// The stream of this program among everything playing, preferring one that is not paused.
fn our_stream<'a>(inputs: &'a [Value], pid: u32, exe: &str) -> Option<&'a Value> {
    let pid = pid.to_string();
    let exe = exe.to_lowercase();
    let ours = |input: &&Value| {
        prop(input, "application.process.id") == Some(pid.as_str())
            || (!exe.is_empty()
                && prop(input, "application.name").is_some_and(|name| name.to_lowercase().contains(&exe)))
    };
    let mut mine = inputs.iter().filter(ours);
    let first = mine.next()?;
    let running = |input: &Value| input.get("corked").and_then(Value::as_bool) != Some(true);
    if running(first) {
        return Some(first);
    }
    Some(mine.find(|input| running(input)).unwrap_or(first))
}

fn milliseconds(usec: Option<&Value>) -> u32 {
    usec.and_then(Value::as_f64).map_or(0, |us| (us / 1000.0).round().max(0.0) as u32)
}

/// Works out the output from the three JSON documents of `pactl` (`info`, `list sinks`,
/// `list sink-inputs`). Pure, so it can be tested with captured output.
pub fn parse_pactl(info: &str, sinks: &str, inputs: &str, pid: u32, exe: &str) -> Option<OutputInfo> {
    let sinks: Value = serde_json::from_str(sinks).ok()?;
    let sinks = sinks.as_array()?;
    let inputs: Value = serde_json::from_str(inputs).unwrap_or(Value::Null);
    let inputs = inputs.as_array().map(Vec::as_slice).unwrap_or(&[]);

    if let Some(stream) = our_stream(inputs, pid, exe) {
        let index = stream.get("sink").and_then(Value::as_u64);
        if let Some(sink) = sinks.iter().find(|s| s.get("index").and_then(Value::as_u64) == index) {
            let total = milliseconds(stream.get("buffer_latency_usec")) + milliseconds(stream.get("sink_latency_usec"));
            return describe_sink(sink, (total > 0).then_some(total));
        }
    }
    // Nothing playing yet: the default output is where the sound will go.
    let info: Value = serde_json::from_str(info).ok()?;
    let default = text(&info, "default_sink_name")?;
    let sink = sinks.iter().find(|s| text(s, "name") == Some(default))?;
    describe_sink(sink, None)
}

#[cfg(target_os = "linux")]
fn pactl(args: &[&str]) -> Option<String> {
    use std::io::Read;
    use std::process::{Command, Stdio};
    use std::time::Instant;
    let mut child = Command::new("pactl")
        .arg("--format=json")
        .args(args)
        // The C locale keeps numbers as "0.00" (a comma would make the JSON invalid).
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let reader = thread::spawn(move || {
        let mut bytes = Vec::new();
        let _ = stdout.read_to_end(&mut bytes);
        bytes
    });
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = reader.join().ok()?;
                return status.success().then(|| String::from_utf8_lossy(&bytes).into_owned());
            }
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(4)),
            // A sound server that does not answer must not hold anything up.
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn probe() -> Option<OutputInfo> {
    let info = pactl(&["info"])?;
    let sinks = pactl(&["list", "sinks"])?;
    let inputs = pactl(&["list", "sink-inputs"]).unwrap_or_default();
    let exe = std::env::current_exe()
        .ok()
        .and_then(|path| path.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_default();
    parse_pactl(&info, &sinks, &inputs, std::process::id(), &exe)
}

// ── Windows and macOS: the device name is all there is ────────────────────────────────────

/// Recognises a Bluetooth output by the name the system gives it.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub fn describe_device_name(name: &str) -> OutputInfo {
    let lower = name.to_lowercase();
    let bluetooth = ["bluetooth", "airpods", "hands-free", "hands free", "a2dp"]
        .iter()
        .any(|word| lower.contains(word));
    let kind = if bluetooth { OutputKind::Bluetooth } else { OutputKind::Other };
    OutputInfo {
        key: format!("dev:{name}"),
        label: name.to_string(),
        kind,
        codec: None,
        reported_ms: None,
        auto_ms: estimate_ms(kind, None, None),
    }
}

#[cfg(not(target_os = "linux"))]
fn probe() -> Option<OutputInfo> {
    use rodio::cpal::traits::{DeviceTrait, HostTrait};
    let name = rodio::cpal::default_host().default_output_device()?.name().ok()?;
    Some(describe_device_name(&name))
}

// ── Watching it while something plays ─────────────────────────────────────────────────────

#[derive(Default)]
struct Wanted {
    /// Sound is playing (or about to): keep looking, the link can change.
    active: bool,
    /// Look once, right now.
    once: bool,
    /// Quick looks left (our stream shows up in the sound server a moment after it starts).
    quick: u8,
    stop: bool,
}

struct Shared {
    current: Mutex<Option<OutputInfo>>,
    /// Grows every time `current` changes, so callers can check cheaply once per frame.
    generation: AtomicU64,
    wanted: Mutex<Wanted>,
    wake: Condvar,
}

/// Looks at the audio output in the background (it runs a few tiny commands, never on the UI
/// thread) and keeps the latest answer.
pub struct OutputWatcher {
    shared: Arc<Shared>,
}

impl OutputWatcher {
    pub fn spawn() -> Self {
        let shared = Arc::new(Shared {
            current: Mutex::new(None),
            generation: AtomicU64::new(0),
            wanted: Mutex::new(Wanted { once: true, ..Wanted::default() }),
            wake: Condvar::new(),
        });
        let worker = shared.clone();
        let spawned = thread::Builder::new()
            .name("organicursos-output".into())
            .spawn(move || watch(worker));
        if let Err(err) = spawned {
            tracing::warn!("No se pudo vigilar la salida de audio: {err}");
        }
        Self { shared }
    }

    /// Tell it whether sound is playing: it looks now and keeps looking every few seconds.
    pub fn set_active(&self, active: bool) {
        let mut wanted = self.shared.wanted.lock();
        if wanted.active == active {
            return;
        }
        wanted.active = active;
        if active {
            wanted.quick = 3;
        }
        drop(wanted);
        self.shared.wake.notify_all();
    }

    /// Looks once more soon (the person opened the sync panel, or changed headphones).
    pub fn refresh(&self) {
        self.shared.wanted.lock().once = true;
        self.shared.wake.notify_all();
    }

    pub fn current(&self) -> Option<OutputInfo> {
        self.shared.current.lock().clone()
    }

    /// The output, but only when it changed since `seen` (updated to now). Cheap enough to call
    /// on every frame.
    pub fn changed(&self, seen: &mut u64) -> Option<OutputInfo> {
        let now = self.shared.generation.load(Ordering::Acquire);
        if now == *seen {
            return None;
        }
        *seen = now;
        self.current()
    }
}

impl Drop for OutputWatcher {
    fn drop(&mut self) {
        self.shared.wanted.lock().stop = true;
        self.shared.wake.notify_all();
    }
}

fn watch(shared: Arc<Shared>) {
    loop {
        // Sleep until there is a reason to look.
        {
            let mut wanted = shared.wanted.lock();
            while !wanted.stop && !wanted.active && !wanted.once {
                shared.wake.wait(&mut wanted);
            }
            if wanted.stop {
                return;
            }
            wanted.once = false;
        }
        if let Some(found) = probe() {
            let mut current = shared.current.lock();
            if current.as_ref() != Some(&found) {
                *current = Some(found);
                shared.generation.fetch_add(1, Ordering::Release);
            }
        }
        // While playing, look again soon at first and then calmly.
        let mut wanted = shared.wanted.lock();
        if wanted.stop {
            return;
        }
        if wanted.active && !wanted.once {
            let pause = if wanted.quick > 0 {
                wanted.quick -= 1;
                Duration::from_millis(1200)
            } else {
                Duration::from_secs(6)
            };
            let _ = shared.wake.wait_for(&mut wanted, pause);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What PipeWire's pulse layer prints for a Bluetooth soundbar (trimmed).
    const BLUETOOTH_SINK: &str = r#"{"index":365,"state":"RUNNING","name":"bluez_output.68_52_10_7A_75_49.1","description":"[AV] Samsung Soundbar C4-Series","driver":"PipeWire","properties":{"api.bluez5.transport":"","api.bluez5.profile":"a2dp-sink","api.bluez5.codec":"sbc_xq","api.bluez5.address":"68:52:10:7A:75:49","device.description":"[AV] Samsung Soundbar C4-Series","device.api":"bluez5","media.class":"Audio/Sink","device.bus":"bluetooth","device.alias":"[AV] Samsung Soundbar C4-Series","device.string":"68:52:10:7A:75:49"}}"#;
    const INTERNAL_SINK: &str = r#"{"index":62,"state":"SUSPENDED","name":"alsa_output.pci-0000_00_1f.3.analog-stereo","description":"(null)","driver":"PipeWire","properties":{"device.bus":"pci","device.api":"alsa","device.description":"Audio Interno","media.class":"Audio/Sink"}}"#;

    fn sinks() -> String {
        format!("[{INTERNAL_SINK},{BLUETOOTH_SINK}]")
    }

    fn info(default: &str) -> String {
        format!(r#"{{"server_name":"PulseAudio (on PipeWire 1.6.8)","default_sink_name":"{default}"}}"#)
    }

    #[test]
    fn a_bluetooth_sink_is_recognised_with_its_codec_and_a_stable_key() {
        let out = parse_pactl(&info("bluez_output.68_52_10_7A_75_49.1"), &sinks(), "[]", 1, "organicursos").unwrap();
        assert_eq!(out.kind, OutputKind::Bluetooth);
        assert_eq!(out.key, "bt:68:52:10:7A:75:49");
        assert_eq!(out.codec.as_deref(), Some("sbc_xq"));
        assert_eq!(out.label, "[AV] Samsung Soundbar C4-Series");
        assert_eq!(out.auto_ms, 150, "nothing reported: the codec's floor applies");
        assert_eq!(out.transport_label(), "Bluetooth · SBC-XQ");
    }

    #[test]
    fn the_default_output_is_used_while_nothing_plays() {
        let out = parse_pactl(&info("alsa_output.pci-0000_00_1f.3.analog-stereo"), &sinks(), "[]", 1, "organicursos").unwrap();
        assert_eq!(out.kind, OutputKind::Other);
        assert_eq!(out.key, "sink:alsa_output.pci-0000_00_1f.3.analog-stereo");
        assert_eq!(out.label, "Audio Interno");
        assert_eq!(out.auto_ms, 0);
    }

    #[test]
    fn our_own_stream_decides_which_sink_counts_and_its_latency() {
        let inputs = r#"[
            {"index":5,"sink":62,"corked":false,"buffer_latency_usec":9000.0,"sink_latency_usec":9000.0,
             "properties":{"application.name":"Firefox","application.process.id":"4242"}},
            {"index":9,"sink":365,"corked":false,"buffer_latency_usec":60000.0,"sink_latency_usec":240000.0,
             "properties":{"application.name":"PipeWire ALSA [organicursos]","application.process.id":"777"}}
        ]"#;
        // Default output is the laptop, but our stream plays on the soundbar.
        let out = parse_pactl(&info("alsa_output.pci-0000_00_1f.3.analog-stereo"), &sinks(), inputs, 777, "organicursos").unwrap();
        assert_eq!(out.key, "bt:68:52:10:7A:75:49");
        assert_eq!(out.reported_ms, Some(300));
        assert_eq!(out.auto_ms, 300, "what the server reports wins when it is above the floor");
    }

    #[test]
    fn a_stream_is_matched_by_name_when_the_process_id_is_missing() {
        let inputs = r#"[{"index":9,"sink":365,"corked":false,"buffer_latency_usec":0.0,"sink_latency_usec":0.0,
            "properties":{"application.name":"PipeWire ALSA [organicursos]"}}]"#;
        let out = parse_pactl(&info("alsa_output.pci-0000_00_1f.3.analog-stereo"), &sinks(), inputs, 1, "organicursos").unwrap();
        assert_eq!(out.kind, OutputKind::Bluetooth);
        assert_eq!(out.reported_ms, None, "zero means the server does not know");
    }

    #[test]
    fn other_programs_streams_are_not_ours() {
        let inputs = r#"[{"index":5,"sink":365,"corked":false,"buffer_latency_usec":1000.0,"sink_latency_usec":1000.0,
            "properties":{"application.name":"Firefox","application.process.id":"4242"}}]"#;
        let out = parse_pactl(&info("alsa_output.pci-0000_00_1f.3.analog-stereo"), &sinks(), inputs, 777, "organicursos").unwrap();
        assert_eq!(out.kind, OutputKind::Other, "falls back to the default output");
    }

    #[test]
    fn the_codec_decides_the_floor_and_unknown_ones_get_a_cautious_default() {
        assert_eq!(bluetooth_floor_ms(Some("aptX-LL")), 40);
        assert_eq!(bluetooth_floor_ms(Some("LDAC")), 180);
        assert_eq!(bluetooth_floor_ms(Some("something-new")), UNKNOWN_BLUETOOTH_MS);
        assert_eq!(bluetooth_floor_ms(None), UNKNOWN_BLUETOOTH_MS);
    }

    #[test]
    fn wired_outputs_only_follow_small_reported_latencies() {
        assert_eq!(estimate_ms(OutputKind::Other, None, None), 0);
        assert_eq!(estimate_ms(OutputKind::Other, None, Some(40)), 40);
        assert_eq!(estimate_ms(OutputKind::Other, None, Some(5000)), MAX_WIRED_MS as i32);
        assert_eq!(estimate_ms(OutputKind::Bluetooth, Some("aac"), Some(5000)), MAX_AUTO_MS);
        assert_eq!(estimate_ms(OutputKind::Bluetooth, Some("aac"), Some(30)), 140);
    }

    #[test]
    fn pulseaudio_style_bluetooth_sinks_are_recognised_too() {
        let sink = r#"[{"index":3,"name":"bluez_sink.AA_BB_CC_DD_EE_FF.a2dp_sink","description":"Buds","properties":{"device.api":"bluez","device.bus":"bluetooth","bluetooth.protocol":"a2dp_sink","bluetooth.codec":"aac"}}]"#;
        let out = parse_pactl(&info("bluez_sink.AA_BB_CC_DD_EE_FF.a2dp_sink"), sink, "[]", 1, "x").unwrap();
        assert_eq!(out.key, "bt:AA:BB:CC:DD:EE:FF");
        assert_eq!(out.codec.as_deref(), Some("aac"));
        assert_eq!(out.auto_ms, 140);
        assert_eq!(out.label, "Buds");
    }

    #[test]
    fn phone_call_profiles_are_quick() {
        let sink = r#"[{"index":3,"name":"bluez_output.AA_BB_CC_DD_EE_FF.1","description":"Buds","properties":{"device.api":"bluez5","device.bus":"bluetooth","api.bluez5.profile":"headset-head-unit"}}]"#;
        let out = parse_pactl(&info("bluez_output.AA_BB_CC_DD_EE_FF.1"), sink, "[]", 1, "x").unwrap();
        assert_eq!(out.codec.as_deref(), Some("msbc"));
        assert_eq!(out.auto_ms, 50);
    }

    #[test]
    fn garbage_from_the_sound_server_is_not_an_output() {
        assert!(parse_pactl("", "", "", 1, "x").is_none());
        assert!(parse_pactl("{}", "[]", "[]", 1, "x").is_none());
        assert!(parse_pactl(&info("nope"), &sinks(), "not json", 1, "x").is_none());
    }

    #[test]
    fn device_names_only_count_as_bluetooth_when_they_say_so() {
        let airpods = describe_device_name("AirPods Pro de Ana");
        assert_eq!(airpods.kind, OutputKind::Bluetooth);
        assert_eq!(airpods.auto_ms, UNKNOWN_BLUETOOTH_MS);
        let speakers = describe_device_name("Altavoces (Realtek Audio)");
        assert_eq!(speakers.kind, OutputKind::Other);
        assert_eq!(speakers.auto_ms, 0);
        assert_eq!(speakers.key, "dev:Altavoces (Realtek Audio)");
    }

    #[test]
    fn codec_names_read_well() {
        assert_eq!(codec_name("sbc_xq"), "SBC-XQ");
        assert_eq!(codec_name("aptx-hd"), "aptX HD");
        assert_eq!(codec_name("opus_05"), "OPUS 05");
    }

    /// Looks at the real sound server of the machine running the tests.
    #[test]
    #[ignore = "needs a running sound server; run with --ignored --nocapture"]
    fn the_real_output_can_be_read() {
        let out = probe();
        println!("salida real: {out:#?}");
        assert!(out.is_some(), "no hay servidor de sonido o pactl no responde");
    }

    #[test]
    fn the_watcher_starts_and_stops_without_leaving_threads_waiting() {
        let watcher = OutputWatcher::spawn();
        watcher.set_active(true);
        watcher.set_active(false);
        watcher.refresh();
        drop(watcher);
    }
}
