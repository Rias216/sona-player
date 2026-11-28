"""Windows application benchmark. See PERFORMANCE.md for commands and metric definitions."""
import argparse
import array
import ctypes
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
import winreg

import win32api
import win32con
import win32gui
import win32pdh as pdh
import win32process
from pywintypes import error as PdhError

ROOT = Path(__file__).resolve().parent
RENDER = "sona::view::render"
OFFLINE_TRACK = "LfgNorryffc"
REMOVABLE_TRACK = "K8v_DaCcORQ"
PROCESS_CYCLES = ctypes.WinDLL("kernel32", use_last_error=True).QueryProcessCycleTime
PROCESS_CYCLES.argtypes = [ctypes.c_void_p, ctypes.POINTER(ctypes.c_uint64)]
PROCESS_CYCLES.restype = ctypes.c_int
PDH_NO_DATA = 0x800007D5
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
MOTION = {"animated": True, "reactive": True, "depth": 100, "speed": 6,
          "reactive_strength": 165}
THEATER_LOOKS.update({
    "fluid-drift": MOTION | {"morph": "Drift"},
    "fluid-liquid": MOTION | {"morph": "Liquid"},
    "fluid-wave": MOTION | {"morph": "Wave"},
    "fluid-ripple": MOTION | {"morph": "Ripple"},
    "aurora-liquid": MOTION | {"background": "Aurora", "morph": "Liquid"},
    "prism-ripple": MOTION | {"background": "Prism", "morph": "Ripple"},
    "orbit-wave": MOTION | {"background": "Orbit", "morph": "Wave"},
    "grid-wave": MOTION | {"background": "Grid", "morph": "Wave"},
    "mosaic-liquid": MOTION | {"background": "Mosaic", "morph": "Liquid"},
    "strips-drift": MOTION | {"background": "Strips", "morph": "Drift"},
    "focus-ripple": MOTION | {"background": "Focus", "morph": "Ripple"},
    "motion-no-art": MOTION | {"morph": "Liquid", "artwork_opacity": 0},
    "motion-no-glow": MOTION | {"morph": "Liquid", "ambient_text": False},
    "fluid-large-text": MOTION | {"morph": "Liquid", "font_size": 72},
    "fluid-one-line": MOTION | {"morph": "Ripple", "lines_before": 0, "lines_after": 0},
})


def audio_pattern(rate, reactive):
    if not reactive:
        return 1, array.array("h", [int(3000 * math.sin(i * math.tau * 330 / rate))
                                   for i in range(rate)]).tobytes()
    samples = array.array("h")
    for i in range(4 * rate):
        t = i / rate
        kick = math.exp(-12 * (t % .5))
        swell = .45 + .35 * math.sin(math.tau * t / 4)
        value = (kick * .54 * math.sin(math.tau * 64 * t)
                 + swell * .24 * math.sin(math.tau * 220 * t)
                 + swell * .12 * math.sin(math.tau * 330 * t))
        samples.append(int(32767 * value))
    return 4, samples.tobytes()


def fixtures(data, args, look):
    count = args.tracks
    songs = json.loads((ROOT / "assets/night-drive.json").read_text(encoding="utf8"))
    covers = sorted(p.stem for p in (ROOT / "assets/covers").glob("*.jpg"))
    tracks = [dict(songs[i % len(songs)], id=f"bench{i:06}", title=f"Track {i:04}",
                   thumbnail=covers[i % len(covers)]) for i in range(count)]
    library = dict(liked=tracks, recent=tracks[:12], playlists=[
        dict(id=1, name="Benchmark playlist", tracks=tracks)],
        playback=dict(volume=0.08, equalizer=dict(enabled=not args.no_eq, bands=[2, 1, -2, 0, 1, 2])))
    library["lyrics"] = dict(look=THEATER_LOOKS[look], reduce_motion=look == "reduced")
    (data / "library.json").write_text(json.dumps(library), encoding="utf8")
    wav = data / "control.wav"
    rate = 44100
    period, tone = audio_pattern(rate, bool(args.theater))
    duration = max(120, math.ceil(args.seconds * 10) + 32)
    with wave.open(str(wav), "wb") as f:
        f.setparams((1, 2, rate, 0, "NONE", ""))
        for _ in range(math.ceil(duration / period)):
            f.writeframesraw(tone)
    downloads = data / "downloads"
    downloads.mkdir()
    for track_id in (OFFLINE_TRACK, REMOVABLE_TRACK):
        track = dict(songs[0], id=track_id, thumbnail=track_id)
        (downloads / f"{track_id}.json").write_text(json.dumps(track), encoding="utf8")
    subprocess.run(["ffmpeg", "-hide_banner", "-loglevel", "error", "-i", str(wav),
                    "-c:a", "aac", "-movflags", "empty_moov+default_base_moof+global_sidx",
                    "-frag_duration", "1000000", str(downloads / f"{OFFLINE_TRACK}.m4a")],
                   check=True)
    shutil.copyfile(downloads / f"{OFFLINE_TRACK}.m4a", downloads / f"{REMOVABLE_TRACK}.m4a")
    return wav


class Session:
    def __init__(self, proc, log):
        self.proc = proc
        self.events = queue.Queue()
        self.buffering_events = 0
        self.process = win32api.OpenProcess(0x1000, False, proc.pid)
        self.query = pdh.OpenQuery()
        self.counter = pdh.AddEnglishCounter(self.query, r"\GPU Engine(*)\Running Time")

        def read():
            for line in proc.stdout:
                log.write(line)
                try:
                    event = json.loads(line)
                except ValueError:
                    continue
                if event.get("event") == "state" and event.get("status") == "Buffering":
                    self.buffering_events += 1
                self.events.put(event)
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
        try:
            pdh.CollectQueryData(self.query)
            gpu = pdh.GetFormattedCounterArray(self.counter, pdh.PDH_FMT_LARGE)
        except PdhError as error:
            if error.winerror & 0xffffffff != PDH_NO_DATA:
                raise
            gpu = {}
        prefix = f"pid_{self.proc.pid}_"
        engines = {k[len(prefix):]: v for k, v in gpu.items() if k.startswith(prefix) and v >= 0}
        times = win32process.GetProcessTimes(self.process)
        cycles = ctypes.c_uint64()
        if not PROCESS_CYCLES(int(self.process), ctypes.byref(cycles)):
            raise ctypes.WinError(ctypes.get_last_error())
        return time.perf_counter(), (times["UserTime"] + times["KernelTime"]) / 10000, cycles.value, engines

    def hwnd(self):
        windows = []

        def match(hwnd, _):
            if (win32process.GetWindowThreadProcessId(hwnd)[1] == self.proc.pid
                    and win32gui.IsWindowVisible(hwnd) and win32gui.GetWindowText(hwnd) == "Sona"):
                windows.append(hwnd)
        win32gui.EnumWindows(match, None)
        if not windows:
            raise RuntimeError("No visible Sona window found")
        return windows[0]

    def capture(self, path):
        from windows_capture import WindowsCapture

        hwnd = self.hwnd()
        # Clear hover in the benchmark window without moving the desktop pointer.
        outside_client = (-32 & 0xffff) | ((-32 & 0xffff) << 16)
        win32gui.SendMessageTimeout(hwnd, win32con.WM_MOUSEMOVE, 0, outside_client,
                                    win32con.SMTO_ABORTIFHUNG, 2000)
        self.request("frame")
        capture = WindowsCapture(cursor_capture=False, window_hwnd=hwnd)
        saved = threading.Event()

        @capture.event
        def on_frame_arrived(frame, control):
            if not saved.is_set() and frame.frame_buffer[50:-30, 30:-30, :3].max() > 40:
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



def measurement(before, after, first, last, response=None, startup=False):
    t0, cpu0, cycles0, gpu0 = first
    t1, cpu1, cycles1, gpu1 = last
    scopes = {}
    for name, end in after["scopes"].items():
        old = before["scopes"].get(name, {})
        # A worker can finish a scope while the UI thread takes a snapshot.
        delta = {key: max(0, value - old.get(key, 0)) for key, value in end.items()}
        if any(delta.values()):
            scopes[name] = delta
    engines = {
        key: (value - gpu0.get(key, 0)) / 10000 for key, value in gpu1.items()
        if startup or (key in gpu0 and value >= gpu0[key])
    }
    gpu_status = ("unavailable" if not engines else
                  "complete" if startup or engines.keys() == gpu0.keys() == gpu1.keys() else "partial")
    return dict(wall_ms=(t1 - t0) * 1000, cpu_ms=cpu1 - cpu0, cpu_cycles=cycles1 - cycles0,
                gpu_engine_ms=engines, gpu_status=gpu_status, gpu_instances=[len(gpu0), len(gpu1)],
                rendered_frames=scopes.get(RENDER, {}).get("calls", 0), response_ms=response or [],
                scopes=scopes, state={key: value for key, value in after.items()
                                      if key not in ("scopes", "event")})


def host_info():
    with winreg.OpenKey(winreg.HKEY_LOCAL_MACHINE, r"HARDWARE\DESCRIPTION\System\CentralProcessor\0") as key:
        cpu = winreg.QueryValueEx(key, "ProcessorNameString")[0].strip()
    mode = win32api.EnumDisplaySettings(None, -1)
    return dict(host=platform.node(), os=platform.platform(), cpu=cpu,
                logical_cpus=os.cpu_count(), display_px=[mode.PelsWidth, mode.PelsHeight],
                refresh_hz=mode.DisplayFrequency)


def run(exe, out, args, look, host):
    with tempfile.TemporaryDirectory(prefix="sona-profile-") as tmp:
        data = Path(tmp)
        wav = fixtures(data, args, look)
        env = os.environ | {"SONA_BENCH_DIR": tmp, "SONA_FIXTURE": str(wav),
                            "SONA_BENCH_FOREGROUND": "1", "SONA_NO_DIALOG": "1"}
        env.pop("SONA_BENCH_OFFLINE", None)
        if not args.live:
            env["SONA_BENCH_OFFLINE"] = "1"
        with (out / "events.jsonl").open("w", encoding="utf8") as log:
            start = time.perf_counter()
            proc = subprocess.Popen([str(exe), "--benchmark"], cwd=ROOT, env=env,
                                    stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                    stderr=subprocess.STDOUT, text=True, encoding="utf8",
                                    errors="replace")
            session = None
            gpu_monitor = None
            try:
                session = Session(proc, log)
                session.wait("ready")
                session.request("frame")
                first_frame = time.perf_counter()
                startup_end = session.counters()
                initial = session.request("profile")
                startup_ms = (first_frame - start) * 1000
                results = dict(exe=str(exe), sha256=hashlib.sha256(exe.read_bytes()).hexdigest(),
                               machine=host, tracks=args.tracks, frames=args.frames,
                               seconds=args.seconds, theater_look=look, eq_enabled=not args.no_eq,
                               reactive_audio=bool(args.theater), captured=args.capture,
                               live=args.live, phases={})
                results["phases"]["startup"] = measurement(
                    {"scopes": {}}, initial, (start, 0, 0, {}), startup_end, [startup_ms], startup=True)

                if shutil.which("nvidia-smi"):
                    gpu_monitor = subprocess.Popen([
                        "nvidia-smi", "--query-gpu=timestamp,name,driver_version,pstate,clocks.gr,clocks.mem",
                        "--format=csv,noheader,nounits", "-lms", "500", "-f", str(out / "gpu-clocks.csv")
                    ], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
                profile_path = out / "profile.json"
                temporary_profile = out / "profile.tmp"

                def save():
                    temporary_profile.write_text(json.dumps(results, indent=2), encoding="utf8")
                    os.replace(temporary_profile, profile_path)
                save()
                session.send("seed-views")

                def phase(name, action, expected=None, redraws=0):
                    before = session.request("profile")
                    started = time.time()
                    first = session.counters()
                    latencies = action()
                    last = session.counters()
                    after = session.request("profile")
                    sample = measurement(before, after, first, last, latencies)
                    sample["started_unix"] = started
                    results["phases"][name] = sample
                    save()
                    if expected and after["page"] != expected:
                        raise RuntimeError(f"{name} reached {after['page']}, expected {expected}")
                    if sample["rendered_frames"] < redraws:
                        raise RuntimeError(f"{name} completed only {sample['rendered_frames']} redraws; expected {redraws}")
                    if sample["gpu_status"] == "complete":
                        gpu = f"{sum(sample['gpu_engine_ms'].values()):7.1f}"
                    else:
                        gpu = sample["gpu_status"]
                    print(f"{name:24} CPU {sample['cpu_ms']:7.1f} ms  GPU {gpu:>11} engine-ms "
                          f" Draws {sample['rendered_frames']:4}", flush=True)
                    return after

                def frames(scroll=None):
                    timings = []
                    for i in range(args.frames):
                        begin = time.perf_counter()
                        if scroll is not None:
                            position = (i * 1171) % scroll if i + 1 < args.frames else scroll
                            session.send(f"scroll {position}")
                        session.request("frame")
                        timings.append((time.perf_counter() - begin) * 1000)
                    return timings

                def frame(command):
                    begin = time.perf_counter()
                    session.send(command)
                    session.request("frame")
                    return [(time.perf_counter() - begin) * 1000]

                def expect_frame(name, page):
                    phase(name, frames, page, redraws=args.frames)

                if not args.theater:
                    for command, page in PAGES.items():
                        phase(command + "-open", lambda: frame("view " + command), page, redraws=1)
                        time.sleep(.35)
                        expect_frame(command, page)
                        if command in ("queue", "seed-album", "liked", "playlist", "search"):
                            count = min(60, args.tracks) if command == "search" else args.tracks
                            end = count * (60 if command == "search" else 52)
                            state = phase(command + "-scroll", lambda: frames(end), page, redraws=args.frames)
                            if count >= 60 and state["scroll"] >= 0:
                                raise RuntimeError(f"{command} did not scroll")
                            if args.capture:
                                for pos in (0, end // 2, end):
                                    frame(f"scroll {pos}")
                                    for _ in range(3):
                                        session.request("frame")
                                    session.capture(out / f"{command}-{pos}.png")
                        elif args.capture and command in ("home", "albums", "artists"):
                            session.capture(out / f"{command}.png")
                    frame("view station")
                    expect_frame("station", "Night Drive Radio")
                    for tab in ("audio", "appearance", "lyrics", "integrations", "shortcuts"):
                        frame("settings-tab " + tab)
                        expect_frame("settings-" + tab, "Settings")

                    frame("view home")
                    phase("sidebar-toggle", lambda: frame("view sidebar"), "Home", redraws=1)
                    time.sleep(.35)
                    frame("view sidebar")
                    phase("track-menu", lambda: frame("view track-menu"), "Home", redraws=1)
                    session.send("inspect-view")
                    if not session.wait("view")["menu"]:
                        raise RuntimeError("Track menu did not open")
                    frame("view downloads")
                    state = phase("remove-download", lambda: frame(f"remove-download {REMOVABLE_TRACK}"))
                    if state["downloads"] != 1 or (data / "downloads" / f"{REMOVABLE_TRACK}.m4a").exists():
                        raise RuntimeError("Download removal did not update the list and disk")

                    def edit_library():
                        samples = []
                        for _ in range(3):
                            samples.extend(frame("like-first"))
                        deadline = time.monotonic() + 5
                        while time.monotonic() < deadline:
                            try:
                                saved = json.loads((data / "library.json").read_text(encoding="utf8"))
                            except PermissionError:
                                time.sleep(.01)
                                continue
                            if len(saved["liked"]) == args.tracks - 1:
                                return samples
                            time.sleep(.01)
                        raise RuntimeError("Timed out waiting for the edited library")

                    phase("library-edit", edit_library)
                    state = phase("endless-shuffle", lambda: frame("shuffle endless"))
                    if not state["upcoming"]:
                        raise RuntimeError("Endless shuffle produced no tracks")
                    frame("shuffle off")
                    frame("view home")
                    time.sleep(1.1)
                    phase("idle", lambda: time.sleep(args.seconds), "Home")

                def play(command, track_id):
                    begin = time.perf_counter()
                    session.send(command)
                    session.wait("state", lambda e: e["id"] == track_id and e["playing"] and e["audioOpen"])
                    return [(time.perf_counter() - begin) * 1000]

                def playback(name, track_id, page=None):
                    start_pos = session.request("sample")["position"]
                    buffering = session.buffering_events
                    state = phase(name, lambda: time.sleep(args.seconds), page)
                    sample = session.request("sample")
                    advance = sample["position"] - start_pos
                    events = session.buffering_events - buffering
                    results["phases"][name].update(audio_advance_seconds=advance, buffering_events=events)
                    save()
                    if state["track"] != track_id or not sample["playing"] or advance < args.seconds * .8:
                        raise RuntimeError(f"{name} playback stalled or changed track ({advance:.2f} s)")
                    if events and not args.live:
                        raise RuntimeError(f"{name} reported {events} buffering events in the local fixture")
                    return state

                def seek(position):
                    begin = time.perf_counter()
                    session.send(f"seek-to {position}")
                    session.wait("seeked", lambda e: abs(e["position"] - position) < .15)
                    return [(time.perf_counter() - begin) * 1000]

                def toggle(playing):
                    begin = time.perf_counter()
                    session.send("toggle")
                    session.wait("state", lambda e: e["playing"] if playing else e["status"] == "Paused")
                    return [(time.perf_counter() - begin) * 1000]

                def check_lyric_jump():
                    def jump():
                        begin = time.perf_counter()
                        seek(55.25)
                        session.request("frame")
                        return [(time.perf_counter() - begin) * 1000]

                    state = phase("lyric-jump", jump, "Lyrics", redraws=1)
                    if state["lyric_line"] is None or state["lyric_line"] < 110:
                        raise RuntimeError("Lyrics did not follow the seek")

                if not args.theater:
                    phase("wav-start", lambda: play("fixture", "fixture"))
                    playback("wav-playback", "fixture")
                phase("aac-start", lambda: play(f"play https://youtu.be/{OFFLINE_TRACK}", OFFLINE_TRACK))
                if not args.theater:
                    playback("aac-playback", OFFLINE_TRACK)
                    hwnd = session.hwnd()
                    session.send("minimize")
                    deadline = time.monotonic() + 5
                    while not win32gui.IsIconic(hwnd):
                        if time.monotonic() > deadline:
                            raise RuntimeError("Sona did not minimize")
                        time.sleep(.02)
                    try:
                        time.sleep(.25)
                        playback("minimized-playback", OFFLINE_TRACK, "Home")
                    finally:
                        win32gui.ShowWindow(hwnd, win32con.SW_RESTORE)
                    session.request("frame")
                session.send("seed-lyrics")
                if not args.theater:
                    frame("mini-lyrics on")
                    playback("mini-lyrics", OFFLINE_TRACK, "Home")
                    frame("mini-lyrics off")

                phase("seek", lambda: seek(10.25))
                phase("pause", lambda: toggle(False))
                if args.capture:
                    seek(10.25)
                phase("lyrics-open", lambda: frame("view lyrics"), "Lyrics", redraws=1)
                deadline = time.monotonic() + 10
                while True:
                    state = session.request("profile")
                    artwork_ready = THEATER_LOOKS[look].get("artwork_opacity") == 0 or state["artwork"]
                    if artwork_ready and state["lyric_line"] is not None:
                        break
                    if time.monotonic() > deadline:
                        raise RuntimeError("Theater artwork or timed lyrics unavailable")
                    time.sleep(.05)
                time.sleep(.8)
                if args.capture:
                    session.capture(out / "theater-paused.png")
                    if args.theater:
                        check_lyric_jump()
                        time.sleep(.45)
                        session.capture(out / "theater-after-seek.png")
                        seek(10.25)
                        time.sleep(.45)
                if not args.theater:
                    phase("paused", lambda: time.sleep(args.seconds), "Lyrics")
                phase("resume", lambda: toggle(True))
                state = playback("synced-lyrics", OFFLINE_TRACK, "Lyrics")
                if state["lyric_line"] <= 20:
                    raise RuntimeError("Synced lyrics did not advance")
                frame("view fullscreen")
                time.sleep(.35)
                state = playback("fullscreen-lyrics", OFFLINE_TRACK, "Lyrics")
                if not state["fullscreen"]:
                    raise RuntimeError("Fullscreen theater did not open")
                if args.theater:
                    expect_frame("fullscreen-redraw", "Lyrics")
                    moving_artwork = (THEATER_LOOKS[look].get("morph")
                                      and THEATER_LOOKS[look].get("artwork_opacity", 1))
                    if args.capture and moving_artwork:
                        first = out / "motion-0.png"
                        second = out / "motion-1.png"
                        session.capture(first)
                        time.sleep(.55)
                        session.capture(second)
                        changed = artwork_motion(first, second)
                        if changed < .01:
                            raise RuntimeError(f"Fullscreen {look} artwork barely changed ({changed:.1%})")
                        results["artwork_motion_fraction"] = changed
                frame("view fullscreen")
                time.sleep(.35)
                frame("view appearance")
                expect_frame("lyrics-controls", "Lyrics")
                if args.theater:
                    toggle(False)
                    frame("view appearance")
                    if not args.capture:
                        check_lyric_jump()
                    if "lyric_timing" in initial:
                        state = phase("lyric-timing", lambda: frame("view timing"), "Lyrics", redraws=1)
                        if not state["lyric_timing"]:
                            raise RuntimeError("Timing correction did not open")
                        if args.capture:
                            session.capture(out / "theater-timing.png")
                        frame("view timing")
                if args.live:
                    found = None

                    def search():
                        nonlocal found
                        begin = time.perf_counter()
                        session.send("search Bladee")
                        found = session.wait("search", lambda e: e["query"] == "Bladee")
                        if not found["count"]:
                            raise RuntimeError(found["message"])
                        return [(time.perf_counter() - begin) * 1000]

                    def open_detail(view, from_page):
                        begin = time.perf_counter()
                        session.send("view " + view)
                        while time.perf_counter() - begin < 15:
                            state = session.request("profile")
                            if state["detail"] and state["page"] != from_page:
                                return [(time.perf_counter() - begin) * 1000]
                            time.sleep(.02)
                        raise RuntimeError(f"Live {view} details unavailable")

                    frame("view home")
                    phase("live-search", search)
                    track_id = found["first"]["id"]
                    phase("live-start", lambda: play("play-result 0", track_id))
                    playback("live-playback", track_id)
                    from_page = session.request("profile")["page"]
                    state = phase("live-artist-open", lambda: open_detail("artist", from_page))
                    expect_frame("live-artist", state["page"])
                    from_page = state["page"]
                    state = phase("live-album-open", lambda: open_detail("album", from_page))
                    expect_frame("live-album", state["page"])

                    def live_lyrics():
                        begin = time.perf_counter()
                        session.send("view lyrics")
                        timings = []
                        for _ in range(2):
                            session.wait("lyrics")
                            timings.append((time.perf_counter() - begin) * 1000)
                        return timings

                    phase("live-lyrics", live_lyrics, "Lyrics")
                    time.sleep(.8)
                    playback("live-theater", track_id, "Lyrics")

                    def download():
                        begin = time.perf_counter()
                        session.send("download-first")
                        event = session.wait("download", lambda e: e["id"] == track_id, timeout=90)
                        if event["error"]:
                            raise RuntimeError(event["error"])
                        session.request("frame")
                        return [(time.perf_counter() - begin) * 1000]

                    frame("view downloads")
                    state = phase("live-download", download, "Downloads")
                    if not (data / "downloads" / f"{track_id}.m4a").is_file() or state["pending"]:
                        raise RuntimeError("Download did not commit the audio file")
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


def spread(samples):
    values = list(samples)
    if not values:
        return None
    return dict(median=statistics.median(values), min=min(values), max=max(values))


def artwork_motion(first, second):
    import numpy as np
    from PIL import Image

    def artwork_region(path):
        with Image.open(path) as image:
            w, h = image.size
            region = image.crop((int(w * .84), int(h * .24), int(w * .96), int(h * .76)))
            return np.asarray(region.convert("RGB"), dtype=np.int16)

    delta = np.abs(artwork_region(first) - artwork_region(second))
    return float(np.any(delta > 1, axis=2).mean())


def summarize(output, capture=False):
    groups = {}
    directories = {}
    for path in sorted(output.glob("build-*-run-*/profile.json")):
        report = json.loads(path.read_text(encoding="utf8"))
        if not report.get("finished"):
            continue
        build, attempt = path.parent.name.rsplit("-run-", 1)
        run_number = attempt.split("-retry-", 1)[0]
        directories[build, run_number] = path.parent
        for name, phase in report["phases"].items():
            groups.setdefault((name, build), []).append(phase)
    summary = dict(phases={})
    print("Phase                    Build                Runs     CPU ms    GPU engine-ms     Draws     p95 ms")
    for (name, build), phases in groups.items():
        gpu_phases = [p for p in phases if p["gpu_status"] == "complete"]
        gpu = spread(sum(p["gpu_engine_ms"].values()) for p in gpu_phases)
        responses = sorted(t for p in phases for t in p["response_ms"])
        p95 = responses[math.ceil(len(responses) * .95)-1] if responses else None
        scope_cycles = {}
        for p in phases:
            for key, values in p["scopes"].items():
                scope_cycles[key] = scope_cycles.get(key, 0) + values["cycles"]
        stats = dict(runs=len(phases), complete_gpu_runs=len(gpu_phases),
                     cpu_ms=spread(p["cpu_ms"] for p in phases),
                     cpu_cycles=spread(p["cpu_cycles"] for p in phases),
                     cpu_percent_of_one_core=spread(100 * p["cpu_ms"] / p["wall_ms"] for p in phases),
                     wall_ms=spread(p["wall_ms"] for p in phases),
                     gpu_engine_ms=gpu,
                     gpu_ms_per_second=spread(1000 * sum(p["gpu_engine_ms"].values()) / p["wall_ms"]
                                              for p in gpu_phases),
                     gpu_ms_per_draw=spread(sum(p["gpu_engine_ms"].values()) / p["rendered_frames"]
                                            for p in gpu_phases if p["rendered_frames"]),
                     busiest_gpu_engine_percent=spread(100 * max(p["gpu_engine_ms"].values()) / p["wall_ms"]
                                                        for p in gpu_phases),
                     rendered_frames=spread(p["rendered_frames"] for p in phases),
                     draw_rate_hz=spread(1000 * p["rendered_frames"] / p["wall_ms"] for p in phases),
                     response_p50_ms=statistics.median(responses) if responses else None,
                     response_p95_ms=p95, response_samples=len(responses),
                     scopes_by_cycles=dict(sorted(scope_cycles.items(), key=lambda item: -item[1])))
        engines = sorted({key for phase in gpu_phases for key in phase["gpu_engine_ms"]})
        stats["gpu_engines_ms"] = {
            key: spread(phase["gpu_engine_ms"][key] for phase in gpu_phases if key in phase["gpu_engine_ms"])
            for key in engines
        }
        summary["phases"].setdefault(name, {})[build] = stats
        gpu_text = f"{gpu['median']:.2f} ({len(gpu_phases)}/{len(phases)})" if gpu else "n/a"
        tail = f"{p95:.2f}" if p95 is not None else "-"
        print(f"{name:24} {build:20} {len(phases):4} {stats['cpu_ms']['median']:10.2f} "
              f"{gpu_text:>16} {stats['rendered_frames']['median']:9g} {tail:>10}")

    if capture:
        import numpy as np
        from PIL import Image

        visuals = summary["visual_comparison"] = {}
        for (build, run_number), before in directories.items():
            if build == "build-1" or build.startswith("build-1-"):
                after_build = build.replace("build-1", "build-2", 1)
                after = directories.get((after_build, run_number))
                if after is None:
                    continue
                for path in sorted(before.glob("*.png")):
                    if path.name.startswith("motion-") or path.name == "theater-timing.png":
                        continue
                    with Image.open(path) as a, Image.open(after / path.name) as b:
                        if a.size != b.size:
                            raise RuntimeError(f"Capture viewport changed for {path.name}: {a.size} vs {b.size}")
                        delta = np.abs(np.asarray(a.convert("RGB"), dtype=np.int16) -
                                       np.asarray(b.convert("RGB"), dtype=np.int16))
                    visuals[f"{before.name}/{path.name}"] = dict(
                        changed_pixel_percent=100 * float(np.any(delta, axis=2).mean()),
                        mean_channel_error=float(delta.mean()), max_channel_error=int(delta.max()))
    (output / "summary.json").write_text(json.dumps(summary, indent=2), encoding="utf8")


def resume_directory(out, exe, args, look, host):
    attempts = [out, *sorted(out.parent.glob(f"{out.name}-retry-*"))]
    for attempt in attempts:
        path = attempt / "profile.json"
        if not path.is_file():
            continue
        report = json.loads(path.read_text(encoding="utf8"))
        if not report.get("finished"):
            continue
        settings = dict(sha256=hashlib.sha256(exe.read_bytes()).hexdigest(), machine=host,
                        tracks=args.tracks, frames=args.frames, seconds=args.seconds,
                        theater_look=look, eq_enabled=not args.no_eq, live=args.live)
        captured = report.get("captured", any(attempt.glob("*.png")))
        if (any(report[key] != value for key, value in settings.items())
                or report.get("reactive_audio", False) != bool(args.theater) or captured != args.capture):
            raise RuntimeError(f"{attempt} has a different executable or workload")
        print(f"Reusing completed run {attempt.name}", flush=True)
        return None
    return out.with_name(f"{out.name}-retry-{len(attempts)}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("executables", nargs="+", type=Path)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--frames", type=int, default=30)
    parser.add_argument("--tracks", type=int, default=512)
    parser.add_argument("--seconds", type=float, default=3)
    parser.add_argument("--no-eq", action="store_true")
    parser.add_argument("--capture", action="store_true")
    parser.add_argument("--theater", nargs="+", choices=THEATER_LOOKS,
                        help="Profile playback and theater with pulsing audio for each selected look")
    parser.add_argument("--live", action="store_true")
    parser.add_argument("--resume", action="store_true",
                        help="Keep completed matching runs and retry unfinished runs in new directories")
    args = parser.parse_args()
    if not math.isfinite(args.seconds) or min(args.frames, args.repeats, args.seconds) <= 0 or not 2 <= args.tracks <= 999999:
        parser.error("Positive sample counts and 2..999999 tracks required")
    for exe in args.executables:
        if not exe.is_file():
            parser.error(f"Executable not found: {exe}")
    host = host_info()
    for rep in range(args.repeats):
        indices = list(range(len(args.executables)))
        looks = args.theater or ["default"]
        if rep % 2:
            indices.reverse()
            looks = list(reversed(looks))
        for look in looks:
            for idx in indices:
                exe = args.executables[idx].resolve()
                name = f"build-{idx+1}" + (f"-{look}" if args.theater else "")
                out = args.output / f"{name}-run-{rep+1}"
                if args.resume and out.exists():
                    out = resume_directory(out, exe, args, look, host)
                    if out is None:
                        continue
                out.mkdir(parents=True)
                run(exe, out, args, look, host)
    summarize(args.output, args.capture)


if __name__ == "__main__":
    main()
