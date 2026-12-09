#!/usr/bin/env python3
"""Build and measure Sona on an ADB-connected Android device."""

import argparse
from collections import defaultdict
from contextlib import contextmanager
import csv
from datetime import datetime
import hashlib
import json
from pathlib import Path
from queue import Empty, Queue
import re
import shlex
import shutil
from statistics import median, quantiles
import subprocess
import sys
from threading import Thread
import time
import uuid
from xml.etree import ElementTree


ROOT = Path(__file__).resolve().parents[1]
PACKAGE = "app.sona.player.benchmark"
INSTRUMENTATION = f"{PACKAGE}/app.sona.player.bench.SonaBenchmark"
APK = ROOT / "android/app/build/outputs/apk/benchmark/app-benchmark.apk"
PENDING_FENCE = (1 << 63) - 1
ADB_DISCONNECT = re.compile(r"device (?:'.*?' )?(?:not found|offline)|no devices|closed", re.I)
INSTALLER = "com.miui.securitycenter/com.miui.permcenter.install.AdbInstallActivity"
SCENARIO_PREFIX = "INSTRUMENTATION_STATUS: sample="
SCREENSHOT_PREFIX = "INSTRUMENTATION_STATUS: screenshot="


def command(args, *, timeout=20, stdin=None):
    result = subprocess.run(
        args, input=stdin, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        encoding="utf-8", errors="replace", timeout=timeout, check=False,
    )
    if result.returncode:
        raise RuntimeError(f"{shlex.join(args)}\n{result.stdout.strip()}")
    return result.stdout.strip()


def select_device(serial):
    devices = {
        fields[0] for line in command(["adb", "devices"]).splitlines()[1:]
        if len(fields := line.split()) >= 2 and fields[1] == "device"
    }
    if serial:
        if serial not in devices:
            raise RuntimeError(f"ADB device {serial} is unavailable")
        return serial
    physical = sorted(device for device in devices if not device.startswith("emulator-"))
    if len(physical) != 1:
        raise RuntimeError("Connect one authorized physical device or specify --serial")
    return physical[0]


class Device:
    def __init__(self, serial):
        self.adb = ["adb", "-s", serial]

    def run(self, *args, retry=False, **kwargs):
        try:
            return command([*self.adb, *args], **kwargs)
        except RuntimeError as error:
            if not retry or not ADB_DISCONNECT.search(str(error)):
                raise
            command([*self.adb, "wait-for-device"], timeout=35)
            return command([*self.adb, *args], **kwargs)

    def shell(self, *args, **kwargs):
        return self.run("shell", shlex.join(args), **kwargs)

    def environment(self):
        battery = self.shell("dumpsys", "battery", retry=True)
        thermal = self.shell("dumpsys", "thermalservice", retry=True)
        temperature = re.search(r"(?m)^\s*temperature:\s*(\d+)", battery)
        status = re.search(r"Thermal Status:\s*(\d+)", thermal)
        return {
            "battery_c": int(temperature[1]) / 10 if temperature else None,
            "thermal_status": int(status[1]) if status else None,
            "sensors_c": {
                name: float(value) for value, name in re.findall(
                    r"Temperature\{mValue=([\d.]+), mType=\d+, mName=([^,]+),", thermal
                )
            },
        }

    def wake(self):
        self.shell("input", "keyevent", "KEYCODE_WAKEUP", retry=True)
        self.shell("wm", "dismiss-keyguard", retry=True)

    def max_refresh(self):
        displays = self.shell("dumpsys", "display", retry=True)
        for line in displays.splitlines():
            if "DisplayDeviceInfo{" in line and "type INTERNAL" in line:
                modes = [float(hz) for hz in re.findall(r"\bfps=([\d.]+)", line)]
                if modes:
                    return max(modes)
        raise RuntimeError("Android did not report the built-in panel modes")

    def install(self, apk, fingerprint):
        installed = self.shell("sh", "-c", f"pm path {PACKAGE} || true", retry=True)
        for line in installed.splitlines():
            if line.startswith("package:") and line.endswith("/base.apk"):
                installed_hash = self.shell("sha256sum", line.removeprefix("package:"), retry=True)
                if installed_hash.startswith(fingerprint):
                    return

        try:
            self.install_once(apk)
        except RuntimeError as error:
            if not (ADB_DISCONNECT.search(str(error)) or "INSTALL_FAILED_USER_RESTRICTED" in str(error)):
                raise
            self.run("wait-for-device", timeout=35)
            self.install_once(apk)

    def install_once(self, apk):
        self.wake()
        with subprocess.Popen(
            [*self.adb, "install", "-r", str(apk)],
            stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8",
            errors="replace",
        ) as process:
            deadline = time.monotonic() + 150
            approved = False
            try:
                while True:
                    try:
                        output, _ = process.communicate(timeout=0.45)
                        break
                    except subprocess.TimeoutExpired:
                        if time.monotonic() >= deadline:
                            raise RuntimeError(f"ADB install timed out for {apk}")
                        if not approved:
                            approved = self.approve_benchmark_install()
            finally:
                if process.poll() is None:
                    process.kill()
                    process.communicate()
        if process.returncode or "Success" not in output:
            raise RuntimeError(f"ADB install failed for {apk}\n{output.strip()}")

    def approve_benchmark_install(self):
        focus = self.shell("dumpsys", "window", "windows", retry=True)
        if not any(INSTALLER in line for line in focus.splitlines() if "mCurrentFocus" in line):
            return False
        hierarchy = self.shell("uiautomator", "dump", "--compressed", "/dev/tty", timeout=12)
        start, end = hierarchy.find("<hierarchy"), hierarchy.rfind("</hierarchy>")
        if start < 0 or end < 0:
            return False
        nodes = list(ElementTree.fromstring(hierarchy[start:end + len("</hierarchy>")]).iter("node"))
        if not any(
            PACKAGE in node.get("text", "") or "Sona Benchmark" in node.get("text", "")
            for node in nodes
        ):
            return False
        for node in nodes:
            text = node.get("text", "").strip().casefold()
            resource = node.get("resource-id", "")
            if (
                node.get("package") == "com.miui.securitycenter"
                and (text in ("install", "allow", "zainstaluj", "zezwól") or resource.endswith(":id/accept"))
                and node.get("enabled") == "true"
            ):
                bounds = list(map(int, re.findall(r"\d+", node.get("bounds", ""))))
                if len(bounds) == 4:
                    x = (bounds[0] + bounds[2]) // 2
                    y = (bounds[1] + bounds[3]) // 2
                    self.shell("input", "tap", str(x), str(y))
                    print("Confirmed the Xiaomi installer prompt for Sona Benchmark.", flush=True)
                    return True
        return False

    def cold_launch(self):
        self.shell("am", "force-stop", PACKAGE, retry=True)
        start = self.shell(
            "am", "start", "-W", "-a", "android.intent.action.MAIN",
            "-n", f"{PACKAGE}/app.sona.player.SonaActivity", timeout=35,
        )
        return dict(re.findall(r"(?m)^(Status|LaunchState|TotalTime|WaitTime):\s*([^\n]+)", start))

    @contextmanager
    def settings(self, changes):
        saved = {setting: self.shell("settings", "get", *setting, retry=True) for setting in changes}
        failed = False
        try:
            for setting, value in changes.items():
                self.shell("settings", "put", *setting, str(value), retry=True)
            yield
        except BaseException:
            failed = True
            raise
        finally:
            restoration_errors = []
            for setting, prior in reversed(list(saved.items())):
                try:
                    if prior == "null":
                        self.shell("settings", "delete", *setting, retry=True)
                    else:
                        self.shell("settings", "put", *setting, prior, retry=True)
                except (RuntimeError, subprocess.SubprocessError) as error:
                    restoration_errors.append(str(error))
            if restoration_errors:
                message = "Could not restore Android settings\n" + "\n".join(restoration_errors)
                if failed:
                    print(message, file=sys.stderr)
                else:
                    raise RuntimeError(message)

    @contextmanager
    def trace(self, path):
        remote = f"/data/misc/perfetto-traces/sona-{uuid.uuid4().hex}.perfetto-trace"
        timeline = ""
        if int(self.shell("getprop", "ro.build.version.sdk")) >= 31:
            timeline = 'data_sources { config { name: "android.surfaceflinger.frametimeline" } }'
        config = f"""
buffers {{ size_kb: 16384 fill_policy: RING_BUFFER }}
duration_ms: 180000
write_into_file: true
file_write_period_ms: 1000
flush_period_ms: 1000
data_sources {{ config {{ name: "linux.process_stats"
  process_stats_config {{ scan_all_processes_on_start: true }}
}} }}
data_sources {{
  config {{
    name: "linux.ftrace"
    ftrace_config {{
      ftrace_events: "sched/sched_switch"
      ftrace_events: "sched/sched_waking"
      ftrace_events: "power/cpu_frequency"
      ftrace_events: "task/task_newtask"
      ftrace_events: "task/task_rename"
      atrace_categories: "gfx"
      atrace_categories: "input"
      atrace_apps: "{PACKAGE}"
    }}
  }}
}}
{timeline}
"""
        output = self.shell(
            "perfetto", "--background-wait", "--txt", "-c", "-", "-o", remote,
            stdin=config, timeout=40,
        )
        pid = re.search(r"(?m)^\s*(\d+)\s*$", output)
        if not pid:
            raise RuntimeError(f"Perfetto did not report a PID: {output}")
        failed = False
        try:
            yield
        except BaseException:
            failed = True
            raise
        finally:
            try:
                try:
                    self.shell("kill", "-TERM", pid[1], retry=True)
                except RuntimeError as error:
                    if "No such process" not in str(error):
                        raise
                deadline = time.monotonic() + 10
                while time.monotonic() < deadline:
                    state = self.shell("sh", "-c", f"ps -p {pid[1]} -o STAT= || true", retry=True)
                    if not state or state.startswith("Z"):
                        break
                    time.sleep(0.2)
                self.run("pull", remote, str(path), retry=True)
                if path.stat().st_size == 0:
                    raise RuntimeError(f"Perfetto produced an empty trace at {path}")
                self.shell("rm", "-f", remote, retry=True)
            except (OSError, RuntimeError, subprocess.SubprocessError) as error:
                if not failed:
                    raise
                print(f"Trace collection failed for {remote}\n{error}", file=sys.stderr)

    def layers(self):
        output = self.shell("dumpsys", "SurfaceFlinger", "--list")
        names = [
            line.removeprefix("RequestedLayerState{").split(" parentId=")[0]
            for line in output.splitlines()
            if f"SurfaceView[{PACKAGE}/" in line and "Background for" not in line
        ]
        return sorted(reversed(names), key=lambda name: "(BLAST)" in name, reverse=True)

    def presentations(self, layer):
        output = self.shell("dumpsys", "SurfaceFlinger", "--latency", layer)
        lines = output.splitlines()
        if not lines or not lines[0].strip().isdigit():
            return None, []
        rows = []
        for line in lines[1:]:
            columns = line.split()
            if len(columns) == 3 and all(value.isdigit() for value in columns):
                desired, present, ready = map(int, columns)
                if 0 < present < PENDING_FENCE:
                    rows.append((desired, present, ready))
        return int(lines[0]), rows


def percentiles(values):
    if not values:
        return {}
    if len(values) == 1:
        return dict.fromkeys(("p50", "p95", "p99", "max"), values[0])
    cuts = quantiles(values, n=100, method="inclusive")
    return {"p50": median(values), "p95": cuts[94], "p99": cuts[98], "max": max(values)}


def measure(device, sample, previous_layer):
    period = None
    raw = []
    layer = previous_layer
    start, end, rendered = sample["start_ns"], sample["end_ns"], sample["state_ns"]
    if previous_layer:
        period, raw = device.presentations(previous_layer)
    if not any(start <= row[1] <= end for row in raw):
        for candidate in device.layers():
            if candidate != previous_layer:
                candidate_period, candidate_rows = device.presentations(candidate)
                if any(start <= row[1] <= end for row in candidate_rows):
                    layer, period, raw = candidate, candidate_period, candidate_rows
                    break
                if not raw and candidate_rows:
                    layer, period, raw = candidate, candidate_period, candidate_rows
    frames = sorted({row for row in raw if start <= row[1] <= end}, key=lambda row: row[1])
    presents = sorted({row[1] for row in frames})
    gaps = [(right - left) / 1e6 for left, right in zip(presents, presents[1:])]
    refresh_budget = 1000 / sample["display_hz"]
    if rendered >= start:
        sample["event_to_ui_state_ms"] = (rendered - start) / 1e6
        after_render = next((stamp for stamp in presents if stamp >= rendered), None)
        if after_render:
            sample["next_present_after_ui_state_ms"] = (after_render - start) / 1e6
    sample.update(
        layer=layer,
        surface_period_ns=period,
        frames=frames,
        presentation_window_ms=(end - start) / 1e6,
        presentation_rate_hz=(1e9 * len(presents) / (end - start)) if end > start else None,
        present_interval_ms=percentiles(gaps),
        intervals_over_1_5_vsync=sum(gap > 1.5 * refresh_budget for gap in gaps),
        estimated_missed_vsyncs=sum(max(0, round(gap / refresh_budget) - 1) for gap in gaps),
    )
    return layer


def read_lines(stdout, queue):
    try:
        for line in stdout:
            queue.put(line.rstrip())
    finally:
        queue.put(None)


def run_iteration(device, options, result, artifact_dir):
    device.shell("am", "force-stop", PACKAGE, retry=True)
    device.wake()
    samples = result["samples"] = []
    lines = result["instrumentation"] = []
    layer = None
    messages = Queue()
    with subprocess.Popen(
        [*device.adb, "shell", "am", "instrument", "-w", "-r", "-e", "refresh",
         options.refresh, "-e", "suite", options.suite, "-e", "workload", options.workload,
         "-e", "backend", options.backend, "-e", "present", options.present,
         "-e", "screenshots", str(options.screenshots).lower(), INSTRUMENTATION],
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8",
        errors="replace",
    ) as process:
        Thread(target=read_lines, args=(process.stdout, messages), daemon=True).start()
        deadline = time.monotonic() + 115
        try:
            while True:
                line = messages.get(timeout=max(0, deadline - time.monotonic()))
                if line is None:
                    break
                if line.startswith(SCENARIO_PREFIX):
                    sample = json.loads(line[len(SCENARIO_PREFIX):])
                    layer = measure(device, sample, layer)
                    samples.append(sample)
                elif line.startswith(SCREENSHOT_PREFIX):
                    name = line[len(SCREENSHOT_PREFIX):]
                    if not re.fullmatch(r"[a-z0-9-]+\.png", name):
                        raise RuntimeError(f"Invalid screenshot filename {name}")
                    artifact_dir.mkdir(exist_ok=True)
                    remote = f"/sdcard/Android/data/{PACKAGE}/files/benchmark/{name}"
                    device.run("pull", remote, str(artifact_dir / name), retry=True)
                    device.shell("rm", "-f", remote, retry=True)
                else:
                    lines.append(line)
        except Empty as error:
            raise RuntimeError("Instrumentation did not finish within 115 seconds\n"
                               + "\n".join(lines)) from error
        finally:
            if process.poll() is None:
                process.kill()
    if "INSTRUMENTATION_CODE: -1" not in lines or not samples:
        raise RuntimeError("Instrumentation failed\n" + "\n".join(lines))
    for sample in samples:
        if sample.get("expect_scroll", sample["name"].startswith("home-scroll")):
            if not sample["present_interval_ms"]:
                raise RuntimeError(f'SurfaceFlinger returned no frame intervals for {sample["name"]}')
        if options.refresh == "max" and abs(sample["display_hz"] - sample["max_display_hz"]) > 0.5:
            raise RuntimeError(
                f'{sample["name"]} ran at {sample["display_hz"]:g} Hz, '
                f'panel maximum is {sample["max_display_hz"]:g} Hz'
            )
    if pid := samples[0].get("process"):
        logs = device.run("logcat", "-d", f"--pid={pid}", "-s", "Sona", retry=True)
        adapter = re.search(r'Selected GPU adapter: "([^"]+)" \(([^)]+)\)', logs)
        if adapter:
            result["adapter"] = {"name": adapter[1], "backend": adapter[2]}


TRACE_QUERY = """
SELECT scenario.name AS scenario, phase.name AS phase, COUNT(*) AS count,
       ROUND(PERCENTILE(phase.dur, 50) / 1e6, 3) AS p50_ms,
       ROUND(PERCENTILE(phase.dur, 95) / 1e6, 3) AS p95_ms,
       ROUND(PERCENTILE(phase.dur, 99) / 1e6, 3) AS p99_ms,
       ROUND(MAX(phase.dur) / 1e6, 3) AS max_ms
FROM slice scenario
JOIN slice phase ON phase.ts >= scenario.ts AND phase.ts < scenario.ts + scenario.dur
WHERE scenario.name GLOB 'Sona *' AND scenario.dur > 0 AND phase.dur > 0
  AND scenario.name NOT IN ('Sona build UI', 'Sona initialize model')
  AND (phase.name GLOB 'GPUI *' OR phase.name GLOB 'wgpu *' OR phase.name = 'Sona build UI')
GROUP BY scenario.id, phase.name
ORDER BY scenario.ts, phase.name
"""


def trace_summary(processor, path):
    result = subprocess.run(
        [processor, "query", "--quiet", "--format", "csv", str(path), TRACE_QUERY],
        capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=50, check=True,
    )
    return {"phases": list(csv.DictReader(result.stdout.splitlines())), "diagnostics": result.stderr.strip()}


def aggregate(iterations):
    groups = defaultdict(list)
    for iteration in iterations:
        if "error" in iteration:
            continue
        for sample in iteration["samples"]:
            groups[(iteration["build"], sample["name"], sample["display_hz"])].append(sample)
    summary = {}
    for (build, name, hz), samples in groups.items():
        gaps = []
        for sample in samples:
            presents = sorted({row[1] for row in sample["frames"]})
            gaps.extend((right - left) / 1e6 for left, right in zip(presents, presents[1:]))
        late = sum(sample["intervals_over_1_5_vsync"] for sample in samples)
        frames = sum(len({row[1] for row in sample["frames"]}) for sample in samples)
        duration = sum(sample["presentation_window_ms"] for sample in samples)
        summary.setdefault(build, {}).setdefault(name, {})[str(hz)] = {
            "sample_count": len(samples),
            "presented_frames": frames,
            "presentation_rate_hz": 1000 * frames / duration if duration > 0 else None,
            "present_intervals": len(gaps),
            "present_interval_ms": percentiles(gaps),
            "late_interval_percent": 100 * late / len(gaps) if gaps else None,
            "event_to_ui_state_ms": percentiles([
                sample["event_to_ui_state_ms"] for sample in samples if "event_to_ui_state_ms" in sample
            ]),
            "next_present_after_ui_state_ms": percentiles([
                sample["next_present_after_ui_state_ms"] for sample in samples
                if "next_present_after_ui_state_ms" in sample
            ]),
        }
    return summary


def compare(summary):
    baseline = summary.get("baseline", {})
    candidate = summary.get("candidate", {})
    comparisons = []
    for name in sorted(baseline.keys() & candidate.keys()):
        for hz in sorted(baseline[name].keys() & candidate[name].keys(), key=float):
            before, after = baseline[name][hz], candidate[name][hz]
            row = {"scenario": name, "display_hz": float(hz), "before": before, "after": after}
            for metric in ("present_interval_ms", "next_present_after_ui_state_ms"):
                old, new = before[metric].get("p95"), after[metric].get("p95")
                if old and new is not None:
                    row[f"{metric}_p95_reduction_percent"] = 100 * (old - new) / old
            comparisons.append(row)
    return comparisons


def print_iteration(number, result):
    print(f'{result["build"]} iteration {number}', flush=True)
    for sample in result["samples"]:
        latency = sample.get("event_to_ui_state_ms")
        name = sample["name"]
        refresh = sample["display_hz"]
        if sample["moves"] and sample["present_interval_ms"]:
            gaps = sample["present_interval_ms"]
            detail = (f'{sample["presentation_rate_hz"]:.1f} presents/s, p95 {gaps["p95"]:.2f} ms, '
                      f'p99 {gaps["p99"]:.2f} ms, max {gaps["max"]:.2f} ms, '
                      f'{sample["intervals_over_1_5_vsync"]} late intervals, '
                      f'{sample["max_dispatch_delay_ns"] / 1e6:.1f} ms max injection delay')
        elif latency is not None:
            detail = f"{latency:.2f} ms to UI state"
            if "next_present_after_ui_state_ms" in sample:
                detail += f', {sample["next_present_after_ui_state_ms"]:.2f} ms to next present'
        else:
            detail = f'{len(sample["frames"])} presented frames'
        print(f"  {name:<16} {refresh:g} Hz  {detail}", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", help="ADB serial, required if multiple phones are connected")
    parser.add_argument("--iterations", type=int, default=3, help="iterations per APK (default 3)")
    parser.add_argument("--apk", type=Path, help="install an existing benchmark APK instead of building")
    parser.add_argument("--baseline-apk", type=Path, help="alternate this APK with the candidate")
    parser.add_argument("--refresh", choices=("max", "current"), default="current")
    parser.add_argument("--suite", choices=("core", "library", "playback", "full"), default="full")
    parser.add_argument("--workload", choices=("stock", "realistic", "extreme"), default="realistic")
    parser.add_argument("--backend", choices=("auto", "vulkan", "gles"), default="auto")
    parser.add_argument("--present", choices=("auto", "fifo", "mailbox"), default="auto")
    parser.add_argument("--trace", action="store_true", help="capture a Perfetto trace per iteration")
    parser.add_argument("--trace-processor", help="Perfetto executable for per-scenario native phase distributions")
    parser.add_argument("--screenshots", action="store_true", help="capture the GPUI surface after state changes")
    parser.add_argument("--cold-launch", action="store_true", help="also measure Android's uninstrumented Activity launch")
    options = parser.parse_args()
    if options.iterations < 1:
        parser.error("--iterations must be positive")
    if options.suite == "playback" and options.workload == "stock":
        parser.error("the playback suite requires the realistic or extreme fixture")
    if options.trace_processor and not options.trace:
        parser.error("--trace-processor requires --trace")
    processor = options.trace_processor or shutil.which("trace_processor") or shutil.which("trace_processor_shell")

    serial = select_device(options.serial)
    device = Device(serial)
    abi = next(
        (abi for abi in device.shell("getprop", "ro.product.cpu.abilist").split(",")
         if abi in ("arm64-v8a", "x86_64")), None,
    )
    if not abi:
        raise RuntimeError(f"No supported Sona ABI on {serial}")
    apk = options.apk.resolve() if options.apk else APK
    run_dir = ROOT / ".bench" / datetime.now().strftime("%Y%m%d-%H%M%S-%f")
    run_dir.mkdir(parents=True)
    report_path = run_dir / "results.json"
    report = {
        "device": device.shell("getprop", "ro.product.model", retry=True),
        "serial": serial,
        "sdk": int(device.shell("getprop", "ro.build.version.sdk", retry=True)),
        "abi": abi, "refresh": options.refresh, "iterations": [],
        "suite": options.suite, "workload": options.workload,
        "backend": options.backend, "present_mode": options.present,
    }
    try:
        changes = {("global", "stay_on_while_plugged_in"): 15}
        changes.update({
            ("system", "accelerometer_rotation"): 0,
            ("system", "user_rotation"): 0,
        })
        if options.refresh == "max":
            maximum = device.max_refresh()
            changes.update({
                ("system", "peak_refresh_rate"): maximum,
                ("system", "min_refresh_rate"): maximum,
            })
            if device.shell("getprop", "ro.miui.ui.version.name", retry=True):
                changes.update({
                    ("system", "user_refresh_rate"): round(maximum),
                    ("secure", "miui_refresh_rate"): round(maximum),
                })
        with device.settings(changes):
            device.wake()
            if not options.apk:
                android = ROOT / "android"
                wrapper = android / ("gradlew.bat" if sys.platform == "win32" else "gradlew")
                subprocess.run(
                    [str(wrapper), ":app:assembleBenchmark", f"-PsonaAbis={abi}"],
                    cwd=android, check=True,
                )
            builds = {"candidate": apk}
            if options.baseline_apk:
                builds = {"baseline": options.baseline_apk.resolve(), **builds}
            report["builds"] = {}
            for name, path in builds.items():
                with path.open("rb") as binary:
                    digest = hashlib.file_digest(binary, "sha256").hexdigest()
                report["builds"][name] = {"apk": str(path), "sha256": digest}
            try:
                installed = None
                failures = []
                for number in range(1, options.iterations + 1):
                    order = list(builds) if number % 2 else list(reversed(builds))
                    for build in order:
                        prefix = f"{build}-{number}"
                        result = {"build": build, "iteration": number}
                        report["iterations"].append(result)
                        print(f"Running {prefix} ({options.workload}, {options.suite})", flush=True)
                        try:
                            if build != installed:
                                device.install(builds[build], report["builds"][build]["sha256"])
                                installed = build
                            result["before"] = device.environment()
                            if options.cold_launch:
                                result["cold_activity_launch"] = device.cold_launch()
                            if options.trace:
                                trace = run_dir / f"{prefix}.perfetto-trace"
                                with device.trace(trace):
                                    run_iteration(device, options, result, run_dir / prefix)
                                if processor:
                                    result["trace"] = trace_summary(processor, trace)
                            else:
                                run_iteration(device, options, result, run_dir / prefix)
                            result["after"] = device.environment()
                        except Exception as error:
                            result["error"] = str(error)
                            failures.append(prefix)
                            print(f"{prefix} failed\n{error}", file=sys.stderr, flush=True)
                        finally:
                            if result.get("samples"):
                                print_iteration(number, result)
                if failures:
                    raise RuntimeError("Failed iterations " + ", ".join(failures))
            finally:
                try:
                    device.shell("am", "force-stop", PACKAGE, retry=True)
                except (RuntimeError, subprocess.SubprocessError) as error:
                    print(f"Could not stop the benchmark process\n{error}", file=sys.stderr)
    except Exception as error:
        report["error"] = str(error)
        raise
    finally:
        report["summary"] = aggregate(report["iterations"])
        if options.baseline_apk:
            report["comparison"] = compare(report["summary"])
        report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        print(f"Results: {report_path}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, subprocess.SubprocessError) as error:
        sys.exit(str(error))
