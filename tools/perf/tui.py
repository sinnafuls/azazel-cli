"""TUI timings in a pty. Usage: python tools/perf/tui.py <azazel> [runs]
Measures: time to first frame (status shows mock/lead), streaming a 200 KB reply (wall, bytes, CPU),
typing echo latency, resize redraw. pywinpty on Windows, pty on Unix."""
import os, sys, time, json, threading, statistics as st, subprocess
exe = os.path.abspath(sys.argv[1]); runs = int(sys.argv[2]) if len(sys.argv) > 2 else 10
root = os.path.join(os.getcwd(), "tmp", "tui"); home = os.path.join(root, "home"); proj = os.path.join(root, "p")
os.makedirs(os.path.join(proj, ".azazel"), exist_ok=True); os.makedirs(home, exist_ok=True)
# Distinct lines: a repeated line trips the runaway-reply rule, which stops the reply and retries it.
text = "".join(f"line {i}: lorem ipsum dolor sit amet {i * 7919 % 10007} consectetur adipiscing elit sed do\n" for i in range(2300))
def script(name, steps):
    p = os.path.join(root, name); json.dump({"lead": steps}, open(p, "w")); return p
big = script("big.json", [{"event_ms": 0, "reply": {"text": text}}] * 3)
# many small deltas
ev = [{"type": "start"}] + [{"type": "text_delta", "index": 0, "delta": text[i:i+100]} for i in range(0, len(text), 100)]
ev.append({"type": "block_end", "index": 0, "block": {"type": "text", "text": text}})
try:
    deltas = script("deltas.json", [{"events": ev}] * 3)
except Exception: deltas = big
env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
env.update(AZAZEL_HOME=home, TERM="xterm-256color")
args = ["--no-memory", "--set", "session.auto_name=false", "--mode", "auto", "--trust", "--cwd", proj]
class Pty:
    def __init__(s, scr, cols=120, rows=40):
        e = dict(env, AZAZEL_MOCK_SCRIPT=scr)
        if os.environ.get("FRESH_HOME"):  # an empty home per run: what a first start pays
            import tempfile; e["AZAZEL_HOME"] = tempfile.mkdtemp(prefix="azhome")
        s.buf = []; s.t0 = time.perf_counter(); s.cols, s.rows = cols, rows
        if os.name == "nt":
            import winpty; s.p = winpty.PtyProcess.spawn([exe] + args, env=e, dimensions=(rows, cols), cwd=proj)
            s.read = lambda: s.p.read(65536)
        else:
            import pty, fcntl, termios, struct
            pid, fd = pty.fork()
            if pid == 0: os.chdir(proj); os.execve(exe, [exe] + args, e)
            s.pid, s.fd = pid, fd; fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))
            s.read = lambda: os.read(fd, 65536).decode("utf8", "replace")
        s.lock = threading.Lock(); s.bytes = 0; s.evs = []
        threading.Thread(target=s.pump, daemon=True).start()
    def pump(s):
        try:
            while True:
                d = s.read()
                if not d: break
                if os.name != 'nt' and '[c' in d and not os.environ.get('NO_DA1'): os.write(s.fd, b'[?62;c')  # a real terminal answers DA1; without it the UI waits 2 s
                with s.lock: s.buf.append(d); s.bytes += len(d.encode()); s.evs.append((time.perf_counter(), len(d.encode())))
        except Exception: pass
    def text(s):
        with s.lock: return "".join(s.buf)
    def wait(s, pat, to=30, since=0):
        t = time.perf_counter()
        while time.perf_counter() - t < to:
            if pat in s.text()[since:]: return time.perf_counter()
            time.sleep(0.001)
        return None
    def write(s, d):
        if os.name == "nt": s.p.write(d)
        else: os.write(s.fd, d.encode())
    def close(s):
        try:
            if os.name == "nt": s.p.terminate(force=True)
            else: os.kill(s.pid, 9); os.waitpid(s.pid, 0)
        except Exception: pass
    def pid_(s): return s.p.pid if os.name == "nt" else s.pid
def cpu(pid):
    try:
        import psutil; c = psutil.Process(pid).cpu_times(); return c.user + c.system
    except Exception: return None
def stat(n, xs, unit="ms"):
    xs = sorted(xs); print(f"{n}: median {st.median(xs):.1f} {unit} p90 {xs[max(0,int(len(xs)*.9)-1)]:.1f} min {xs[0]:.1f} max {xs[-1]:.1f} (n={len(xs)})")
# 1 first frame
ff = []
for _ in range(runs):
    p = Pty(big); t = p.wait("mock/lead")
    if t: ff.append((t - p.t0) * 1000)
    p.close()
stat("first frame", ff)
if os.environ.get("FIRST_ONLY"): sys.exit()
# 2 streaming + typing + resize
for label, scr in (("200KB 1 delta", big), ("200KB 100B deltas", deltas)):
    walls, bs, cpus, frames = [], [], [], []
    for _ in range(max(3, runs // 3)):
        p = Pty(scr); p.wait("mock/lead"); time.sleep(0.3)
        n0 = p.bytes; c0 = cpu(p.pid_()); t = time.perf_counter(); p.write("go"); time.sleep(0.2); p.write("\r")
        # done when output idles 500 ms after first big burst
        last = time.perf_counter()
        while True:
            time.sleep(0.05)
            with p.lock: lt = p.evs[-1][0] if p.evs else 0
            if time.perf_counter() - lt > 0.6 and lt > t: break
            if time.perf_counter() - t > 60: break
        walls.append((lt - t - 0.2) * 1000); bs.append((p.bytes - n0) / 1024)
        with p.lock: ne = [e for e in p.evs if e[0] > t]
        frames.append(len(ne))
        c1 = cpu(p.pid_()); cpus.append((c1 - c0) * 1000 if c0 is not None and c1 is not None else 0)
        p.close()
    stat(label + " wall", walls); stat(label + " KB written", bs, "KB"); stat(label + " cpu", cpus); stat(label + " write chunks", frames, "chunks")
# typing latency
lat = []
p = Pty(big); p.wait("mock/lead"); time.sleep(0.5)
for i in range(30):
    ch = "abcdefghij"[i % 10]; n = len(p.text()); t = time.perf_counter(); p.write(ch)
    while len(p.text()) == n and time.perf_counter() - t < 2: time.sleep(0.0005)
    lat.append((time.perf_counter() - t) * 1000); time.sleep(0.05)
stat("keystroke->echo", lat)
# resize
rs = []
for i in range(10):
    n = len(p.text()); t = time.perf_counter()
    cols = 100 + (i % 2) * 20
    if os.name == "nt": p.p.setwinsize(40, cols)
    else:
        import fcntl, termios, struct; fcntl.ioctl(p.fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, cols, 0, 0)); os.kill(p.pid, 28)
    while len(p.text()) == n and time.perf_counter() - t < 2: time.sleep(0.0005)
    time.sleep(0.15); rs.append((time.perf_counter() - t) * 1000 - 150 if False else (time.perf_counter() - t) * 1000 - 150)
stat("resize->redraw(approx)", rs)
p.close()
