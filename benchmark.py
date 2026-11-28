"""Windows application benchmark. See PERFORMANCE.md for commands and metric definitions."""
import argparse
import array
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import queue
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
import wave

import win32api
import win32gui
import win32pdh as pdh
import win32process

ROOT = Path(__file__).resolve().parent
PAGES = {
    "home": "Home", "browse": "Browse", "radio": "Radio", "featured": "Night Drive",
    "search": "Search", "liked": "Liked Songs", "playlists": "Playlists",
    "playlist": "Benchmark playlist", "albums": "Albums", "artists": "Artists",
    "seed-artist": "Benchmark artist", "seed-album": "Benchmark album", "queue": "Queue",
    "recent": "Recently Played", "mixes": "Your Mixes", "mix": "Daily Mix 1",
    "downloads": "Downloads", "settings": "Settings",
}


THEATER_LOOKS = {
    "default": {}, "no-glow": {"ambient_text": False},
    "no-art": {"artwork_opacity": 0}, "still": {"animated": False, "reactive": False},
    "grid": {"background": "Grid"}, "mosaic": {"background": "Mosaic"},
    "strips": {"background": "Strips"}, "orbit": {"background": "Orbit"},
    "aurora": {"background": "Aurora"}, "prism": {"background": "Prism"},
    "focus": {"background": "Focus"}, "reduced": {},
}


def fixtures(data, count, look="default"):
    songs = json.loads((ROOT / "assets/night-drive.json").read_text(encoding="utf8"))
    covers = sorted(p.stem for p in (ROOT / "assets/covers").glob("*.jpg"))
    tracks = [dict(songs[i % len(songs)], id=f"bench{i:06}", title=f"Track {i:04}",
                   thumbnail=covers[i % len(covers)]) for i in range(count)]
    library = dict(liked=tracks, recent=tracks[:12], playlists=[
        dict(id=1, name="Benchmark playlist", tracks=tracks)],
        playback=dict(volume=0.08, equalizer=dict(enabled=True, bands=[2, 1, -2, 0, 1, 2])))
    library["lyrics"] = dict(look=THEATER_LOOKS[look], reduce_motion=look == "reduced")
    (data / "library.json").write_text(json.dumps(library), encoding="utf8")
    wav = data / "control.wav"
    rate = 44100
    tone = array.array("h", [int(3000 * math.sin(i * 2 * math.pi * 330 / rate))
                             for i in range(rate)]).tobytes()
    with wave.open(str(wav), "wb") as f:
        f.setparams((1, 2, rate, 0, "NONE", ""))
        f.writeframes(tone * 60)
    downloads = data / "downloads"
    downloads.mkdir()
    track = dict(songs[0], id="LfgNorryffc")
    (downloads / (track["id"] + ".json")).write_text(json.dumps(track), encoding="utf8")
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-i", str(wav),
                    "-c:a", "aac", "-movflags", "empty_moov+default_base_moof+global_sidx",
                    "-frag_duration", "1000000", str(downloads / (track["id"] + ".m4a"))],
                   check=True)
    return wav


class Session:
    def __init__(self, proc, log):
        self.proc = proc
        self.events = queue.Queue()
        self.process = win32api.OpenProcess(0x1000, False, proc.pid)
        self.query = pdh.OpenQuery()
        self.counter = pdh.AddEnglishCounter(self.query, r"\GPU Engine(*)\Running Time")

        def read():
            for line in proc.stdout:
                log.write(line)
                try:
                    self.events.put(json.loads(line))
                except ValueError:
                    pass
            self.events.put(None)

        self.reader = threading.Thread(target=read, daemon=True)
        self.reader.start()

    def close(self):
        self.reader.join(timeout=5)
        pdh.CloseQuery(self.query)
        self.process.Close()

    def send(self, command):
        self.proc.stdin.write(command + "\n")
        self.proc.stdin.flush()

    def wait(self, event, predicate=lambda _: True, timeout=30):
        deadline = time.monotonic() + timeout
        while True:
            try:
                item = self.events.get(timeout=max(0, deadline - time.monotonic()))
            except queue.Empty:
                raise RuntimeError(f"Timeout waiting for {event}") from None
            if item is None:
                raise RuntimeError(f"Application exited while waiting for {event}")
            if item.get("event") == event and predicate(item):
                return item

    def request(self, command):
        self.send(command)
        return self.wait(command)

    def counters(self):
        pdh.CollectQueryData(self.query)
        gpu = pdh.GetFormattedCounterArray(self.counter, pdh.PDH_FMT_LARGE)
        prefix = f"pid_{self.proc.pid}_"
        engines = {k[len(prefix):]: v for k, v in gpu.items() if k.startswith(prefix)}
        if not engines:
            raise RuntimeError("No GPU engine counters for Sona")
        times = win32process.GetProcessTimes(self.process)
        return time.perf_counter(), (times["UserTime"] + times["KernelTime"]) / 10000, engines

    def capture(self, path):
        from windows_capture import WindowsCapture
        windows = []
        def match(hwnd, _):
            if (win32process.GetWindowThreadProcessId(hwnd)[1] == self.proc.pid
                    and win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd) == "Sona"):
                windows.append(hwnd)
        win32gui.EnumWindows(match, None)
        capture = WindowsCapture(cursor_capture=False, window_hwnd=windows[0])
        saved = threading.Event()

        @capture.event
        def on_frame_arrived(frame, control):
            if frame.frame_buffer[50:-30, 30:-30, :3].max() > 40:
                frame.convert_to_bgr().save_as_image(str(path))
                saved.set()
                control.stop()

        @capture.event
        def on_closed():
            pass

        handle = capture.start_free_threaded()
        if not saved.wait(10):
            handle.stop()
            raise RuntimeError("No window capture frame")
        handle.wait()
        if not path.is_file():
            raise RuntimeError(f"Missing screenshot {path}")



def run(exe, out, args, look):
    with tempfile.TemporaryDirectory(prefix="sona-profile-") as tmp:
        data = Path(tmp)
        wav = fixtures(data, args.tracks, look)
        env = os.environ | {"SONA_BENCH_DIR": tmp, "SONA_FIXTURE": str(wav),
                            "SONA_BENCH_FOREGROUND": "1"}
        with (out / "events.jsonl").open("w", encoding="utf8") as log:
            start = time.perf_counter()
            proc = subprocess.Popen([str(exe), "--benchmark"], cwd=ROOT, env=env,
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, encoding="utf8",
                                    errors="replace")
            session = None
            gpu_monitor = None
            try:
                if shutil.which("nvidia-smi"):
                    gpu_monitor = subprocess.Popen([
                        "nvidia-smi", "--query-gpu=timestamp,name,driver_version,pstate,clocks.gr,clocks.mem",
                        "--format=csv,noheader,nounits", "-lms", "500", "-f", str(out / "gpu-clocks.csv")
                    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                session = Session(proc, log)
                session.wait("ready")
                session.request("frame")
                startup_ms = (time.perf_counter() - start) * 1000
                initial = session.request("profile")
                results = dict(exe=str(exe), sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                               host=platform.node(), os=platform.platform(), tracks=args.tracks,
                               frames=args.frames, seconds=args.seconds, theater_look=look,
                               startup_ms=startup_ms, startup=initial, phases={})
                def save():
                    (out / "profile.json").write_text(json.dumps(results, indent=2), encoding="utf8")
                save()
                session.send("seed-views")

                def phase(name, action, expected=None):
                    before = session.request("profile")
                    started = time.time()
                    t0, cpu0, gpu0 = session.counters()
                    latencies = action()
                    t1, cpu1, gpu1 = session.counters()
                    after = session.request("profile")
                    if expected and after["page"] != expected:
                        raise RuntimeError(f"{name} reached {after['page']}, expected {expected}")
                    scopes = {}
                    for key, end in after["scopes"].items():
                        old = before["scopes"].get(key, {})
                        delta = {k: v - old.get(k, 0) for k, v in end.items()}
                        if delta["calls"]:
                            scopes[key] = delta
                    engines = {k: (v - gpu0.get(k, 0)) / 10000 for k, v in gpu1.items()}
                    results["phases"][name] = dict(started_unix=started, wall_ms=(t1-t0)*1000, cpu_ms=cpu1-cpu0,
                        gpu_engine_ms=engines, response_ms=latencies, scopes=scopes,
                        state={k: v for k, v in after.items() if k not in ("scopes", "event")})
                    save()
                    print(f"{name:24} CPU {cpu1-cpu0:7.1f} ms  GPU {sum(engines.values()):7.1f} engine-ms", flush=True)

                def frames(scroll=False):
                    timings = []
                    for i in range(args.frames):
                        begin = time.perf_counter()
                        if scroll:
                            session.send(f"scroll {(i * 1171) % (args.tracks * 52)}")
                        session.request("frame")
                        timings.append((time.perf_counter() - begin) * 1000)
                    return timings

                if not args.theater:
                    for command, page in PAGES.items():
                        session.send("view " + command)
                        session.request("frame")
                        time.sleep(.3)
                        phase(command, frames, page)
                        if command in ("queue", "seed-album", "liked"):
                            phase(command + "-scroll", lambda: frames(True), page)
                            if args.capture:
                                for pos in (0, args.tracks * 26, args.tracks * 52):
                                    session.send(f"scroll {pos}")
                                    for _ in range(3):
                                        session.request("frame")
                                    session.capture(out / f"{command}-{pos}.png")
                    session.send("view station")
                    phase("station", frames, "Night Drive Radio")
                    for tab in ("appearance", "lyrics", "integrations", "shortcuts"):
                        session.send("settings-tab " + tab)
                        phase("settings-" + tab, frames, "Settings")
                    session.send("view home")
                    phase("idle", lambda: time.sleep(args.seconds), "Home")

                def play(command, track_id):
                    begin = time.perf_counter()
                    session.send(command)
                    session.wait("state", lambda e: e["id"] == track_id and e["playing"])
                    return [(time.perf_counter() - begin) * 1000]

                phase("wav-start", lambda: play("fixture", "fixture"))
                phase("wav-playback", lambda: time.sleep(args.seconds))
                phase("aac-start", lambda: play("play https://youtu.be/LfgNorryffc", "LfgNorryffc"))
                phase("aac-playback", lambda: time.sleep(args.seconds))
                session.send("seed-lyrics")
                if args.capture:
                    session.send("toggle")
                    session.wait("state", lambda e: e["status"] == "Paused")
                    sample = session.request("sample")
                    session.send(f"seek {10 - sample['position']}")
                    session.wait("seeked")
                    session.send("view lyrics")
                    time.sleep(1.3)
                    session.capture(out / "theater-paused.png")
                    session.send("toggle")
                    session.wait("state", lambda e: e["playing"])
                session.send("view lyrics")
                time.sleep(.8)
                phase("synced-lyrics", lambda: time.sleep(args.seconds), "Lyrics")
                session.send("view fullscreen")
                time.sleep(.8)
                phase("fullscreen-lyrics", lambda: time.sleep(args.seconds), "Lyrics")
                session.send("view fullscreen")
                time.sleep(.4)
                session.send("view appearance")
                phase("lyrics-controls", frames, "Lyrics")
                session.send("seek 4")
                session.wait("seeked")
                sample = session.request("sample")
                if not sample["playing"] or sample["position"] < 4:
                    raise RuntimeError(f"Seek failed: {sample}")
                session.send("toggle")
                session.wait("state", lambda e: e["status"] == "Paused")
                time.sleep(.8)
                phase("paused", lambda: time.sleep(args.seconds))
                if args.live:
                    def search():
                        session.send("search Bladee")
                        hit = session.wait("search")
                        if not hit["count"]:
                            raise RuntimeError(hit["message"])
                    phase("live-search", search)
                    def stream():
                        session.send("play-result 0")
                        session.wait("state", lambda e: e["playing"])
                    phase("live-start", stream)
                    phase("live-playback", lambda: time.sleep(args.seconds))
                    session.send("view artist")
                    phase("live-artist", frames)
                    session.send("download-first")
                    deadline = time.monotonic() + 90
                    while session.request("profile")["pending"]:
                        if time.monotonic() > deadline:
                            raise RuntimeError("Download timed out")
                        time.sleep(.2)
                    if session.request("profile")["downloads"] < 2:
                        raise RuntimeError("Download failed")
                session.send("quit")
                if proc.wait(timeout=20):
                    raise RuntimeError(f"Application exited with {proc.returncode}")
                results["finished"] = True
                save()
            finally:
                if gpu_monitor:
                    gpu_monitor.terminate()
                    gpu_monitor.wait()
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()
                if session:
                    session.close()


def summarize(output):
    groups = {}
    for path in sorted(output.glob("build-*-run-*/profile.json")):
        report = json.loads(path.read_text(encoding="utf8"))
        if not report.get("finished"):
            continue
        build = path.parent.name.split("-run-")[0]
        for name, phase in report["phases"].items():
            groups.setdefault((name, build), []).append(phase)
    print("Phase                    Build    Runs    CPU ms   GPU engine-ms    Response p95 ms")
    for (name, build), phases in groups.items():
        cpu = statistics.median(p["cpu_ms"] for p in phases)
        gpu = statistics.median(sum(p["gpu_engine_ms"].values()) for p in phases)
        responses = sorted(t for p in phases for t in p["response_ms"] or [])
        p95 = responses[math.ceil(len(responses) * .95)-1] if responses else None
        tail = f"{p95:.2f}" if p95 is not None else "-"
        print(f"{name:24} {build:8} {len(phases):4} {cpu:9.2f} {gpu:15.2f} {tail:18}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executables", nargs="+", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--frames", type=int, default=30)
    parser.add_argument("--tracks", type=int, default=512)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--capture", action="store_true")
    parser.add_argument("--theater", nargs="+", choices=THEATER_LOOKS,
                        help="Only profile playback and theater, once per selected look")
    parser.add_argument("--live", action="store_true")
    args = parser.parse_args()
    if min(args.frames, args.repeats, args.seconds) <= 0 or not 2 <= args.tracks <= 999999:
        parser.error("Positive sample counts and 2..999999 tracks required")
    for rep in range(args.repeats):
        for idx in (range(len(args.executables)) if rep % 2 == 0 else reversed(range(len(args.executables)))):
            exe = args.executables[idx].resolve()
            for look in args.theater or ["default"]:
                name = f"build-{idx+1}" + (f"-{look}" if args.theater else "")
                out = args.output / f"{name}-run-{rep+1}"
                out.mkdir(parents=True)
                run(exe, out, args, look)
    summarize(args.output)


if __name__ == "__main__":
    main()
