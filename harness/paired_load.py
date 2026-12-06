"""Advance both runner pools together, recovering previously admitted runs on restart."""
from concurrent.futures import ThreadPoolExecutor
import json
import time

import load_wave as load

BACKENDS = ("stock", "playlet")
STATUS = {key: {"phase": "Starting", "backend": key} for key in BACKENDS}


def open_state(saved):
    if saved.get("version") == 2:
        return saved
    return {"version": 2, "number": 0, "stock": saved, "playlet": {"wave": None, "history": []}}


def begin(state, specs, git):
    state["number"] += 1
    first = load.new_wave(state["number"], specs, git)
    for backend in BACKENDS:
        wave = first if backend == "stock" else load.new_wave(state["number"], specs, git)
        wave.update(backend=backend, paired=True, started=first["started"])
        state[backend]["wave"] = wave


def status(state, key, phase, **extra):
    side = state[key]
    wave = side["wave"]
    STATUS[key] = {"backend": key, "phase": phase, "history": side["history"], "gap": load.PAUSE,
                   "current": load.summary(wave) if wave else None, **extra}


def advance(side, workers, next_scan, specs):
    wave = side["wave"]
    pending = [i for i, row in enumerate(wave["items"]) if "id" not in row and "rejected" not in row]
    retry = load.batch(workers, side, pending[:load.CLIENTS], load.submit, specs) if pending else False
    if time.monotonic() >= next_scan:
        try:
            terminal = load.completed(wave)
            for start in range(0, len(terminal), load.CLIENTS):
                retry |= load.batch(workers, side, terminal[start:start + load.CLIENTS], load.check, specs)
        except (ValueError, OSError) as error:
            load.record_retry(wave, "history", error)
            retry = True
        next_scan = time.monotonic() + 6
    stats = load.summary(wave)
    wave["peak_backlog"] = max(wave["peak_backlog"], stats["backlog"])
    if stats["finished"] + stats["rejected"] == stats["planned"]:
        wave["ended"] = time.time()
        side["history"] = (side["history"] + [load.summary(wave)])[-12:]
    return next_scan, retry


def drive():
    specs = json.loads((load.ROOT/"expected.json").read_text())
    saved = json.loads(load.STATE.read_text()) if load.STATE.exists() else {"wave": None, "history": []}
    state = open_state(saved)
    scans = dict.fromkeys(BACKENDS, 0)
    with ThreadPoolExecutor(2) as pair, ThreadPoolExecutor(2 * load.CLIENTS) as workers:
        while True:
            active = [k for k in BACKENDS if state[k]["wave"] and "ended" not in state[k]["wave"]]
            if not active:
                ended = max((state[k]["wave"] or {}).get("ended", 0) for k in BACKENDS)
                if ended and time.time() < ended + load.PAUSE:
                    for k in BACKENDS:
                        status(state, k, "Between waves", next_at=ended + load.PAUSE)
                    time.sleep(1)
                    continue
                gates = [load.SUITE, load.SUITE.parent/"playlet"/"status.json"]
                if not all(p.is_file() and load.qualified(json.loads(p.read_text())["cases"], specs) for p in gates):
                    for k in BACKENDS:
                        status(state, k, "Waiting for both conformance suites")
                    time.sleep(3)
                    continue
                begin(state, specs, json.loads((load.ROOT/"git.json").read_text()))
                load.save(state)
                active = list(BACKENDS)
            tasks = {}
            for k in BACKENDS:
                if k in active:
                    w = state[k]["wave"]
                    phase = "Submitting" if any("id" not in r and "rejected" not in r for r in w["items"]) else "Draining"
                    status(state, k, phase if w.get("paired") else "Draining previous stock wave")
                    tasks[k] = pair.submit(advance, state[k], workers, scans[k], specs)
                else:
                    status(state, k, "Waiting for paired wave" if not state["number"] else "Waiting for the other pool to drain")
            retry = False
            for k, task in tasks.items():
                scans[k], again = task.result()
                retry |= again
            load.save(state)
            if retry or all(not any("id" not in r and "rejected" not in r for r in state[k]["wave"]["items"]) for k in active):
                time.sleep(2)
