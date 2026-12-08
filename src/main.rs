use std::{
    env,
    ffi::OsStr,
    process::{Command, ExitCode, ExitStatus, Stdio},
};

const HELP: &str = "\
Usage: ds5-vibrate <audio-file | ->

Play an audio file as HD haptics on a USB DualSense.
Use - to read audio from stdin. Requires ffmpeg, pactl, and pw-play,
and a four-channel DualSense output in PipeWire.";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    match (args.next(), args.next()) {
        (Some(input), None) if input == "-h" || input == "--help" => {
            println!("{HELP}");
            ExitCode::SUCCESS
        }
        (Some(input), None) => match play(&input) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("ds5-vibrate: {error}");
                ExitCode::FAILURE
            }
        },
        _ => {
            eprintln!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn dualsense_sink() -> Result<(String, &'static str), String> {
    let output = Command::new("pactl")
        .env("LC_ALL", "C")
        .args(["list", "sinks"])
        .stderr(Stdio::inherit())
        .output()
        .map_err(|error| format!("start pactl: {error}"))?;
    check_status("pactl", output.status)?;
    let sinks = String::from_utf8_lossy(&output.stdout);
    let mut matches = sinks.split("Sink #").filter_map(|block| {
        let lines = || block.lines().map(str::trim);
        let has = |value| lines().any(|line| line == value);
        // The standard and Edge models have distinct Sony USB product IDs.
        if has("device.bus = \"usb\"")
            && has("device.vendor.id = \"0x054c\"")
            && (has("device.product.id = \"0x0ce6\"") || has("device.product.id = \"0x0df2\""))
        {
            let map = match lines().find_map(|line| line.strip_prefix("Channel Map: "))? {
                "front-left,front-right,rear-left,rear-right" => "FL,FR,RL,RR",
                "aux0,aux1,aux2,aux3" => "AUX0,AUX1,AUX2,AUX3",
                _ => return None,
            };
            let name = lines().find_map(|line| line.strip_prefix("Name: "))?;
            return Some((name, map));
        }
        None
    });
    let (sink, map) = matches.next().ok_or(
        "no four-channel USB DualSense output found; connect it by USB and enable its four-channel output profile",
    )?;
    if matches.next().is_some() {
        return Err(
            "multiple four-channel DualSense outputs found; leave only one connected".into(),
        );
    }
    Ok((sink.into(), map))
}

fn play(input: &OsStr) -> Result<(), String> {
    let (sink, channel_map) = dualsense_sink()?;
    let mut decoder = Command::new("ffmpeg");
    decoder.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-i"]);
    if input == "-" {
        decoder.arg("pipe:0").stdin(Stdio::inherit());
    } else {
        decoder.arg(input).stdin(Stdio::null());
    }
    let mut decoder = decoder
        // Normalize to stereo first so mono is sent to both actuators.
        // The front channels feed the headphone output, so leave them silent.
        .args([
            "-map",
            "0:a:0",
            "-af",
            "aformat=channel_layouts=stereo,pan=quad|FL=0*FL|FR=0*FR|BL=FL|BR=FR",
            "-ar",
            "48000",
            "-f",
            "s16le",
            "pipe:1",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|error| format!("start ffmpeg: {error}"))?;

    let playback = Command::new("pw-play")
        .args([
            "--target",
            &sink,
            "--properties",
            "{ node.dont-fallback = true node.dont-reconnect = true stream.dont-remix = true }",
            "--raw",
            "--rate=48000",
            "--format=s16",
            "--channels=4",
            "--channel-map",
            channel_map,
            "-",
        ])
        .stdin(decoder.stdout.take().unwrap())
        .status()
        .map_err(|error| format!("run pw-play: {error}"))
        .and_then(|status| check_status("pw-play", status));
    if playback.is_err() {
        let _ = decoder.kill();
    }
    let decoded = decoder.wait();
    playback?;
    check_status(
        "ffmpeg",
        decoded.map_err(|error| format!("wait for ffmpeg: {error}"))?,
    )
}

fn check_status(program: &str, status: ExitStatus) -> Result<(), String> {
    if status.success() {
        Ok(())
    } else {
        Err(format!("{program} exited with {status}"))
    }
}
