"""Long session in print mode: N read turns of a 50 KB file; wall, CPU, peak RSS (needs psutil). Then --continue time.
Usage: python tools/perf/long.py <azazel> [turns]"""
import os, sys, time, json, subprocess, psutil
exe = os.path.abspath(sys.argv[1]); n = int(sys.argv[2]) if len(sys.argv) > 2 else 300
root = os.path.join(os.getcwd(), "tmp", "long"); home = os.path.join(root, "home"); proj = os.path.join(root, "p")
os.makedirs(os.path.join(proj, ".azazel"), exist_ok=True); os.makedirs(home, exist_ok=True)
open(os.path.join(proj, "big.txt"), "w").write(("x" * 99 + "\n") * 500)
steps = [{"reply": {"tool_calls": [{"id": f"c{i}", "name": "read", "input": {"path": "big.txt"}}]}} for i in range(n)]
steps += [{"reply": {"text": "done"}}] * 3
sp = os.path.join(root, "s.json"); json.dump({"lead": steps}, open(sp, "w"))
env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
env.update(AZAZEL_HOME=home, AZAZEL_MOCK_SCRIPT=sp)
base = ["--no-memory", "--set", "session.auto_name=false", "--mode", "auto", "--cwd", proj]
def run(extra, prompt):
    t = time.perf_counter(); p = psutil.Popen([exe, "-p"] + base + extra + [prompt], env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, cwd=proj)
    peak = 0
    while p.poll() is None:
        try: peak = max(peak, p.memory_info().rss)
        except Exception: pass
        time.sleep(0.02)
    c = p.cpu_times() if False else None
    out = p.stdout.read()[-200:]; return (time.perf_counter() - t), peak / 1e6, out
w, rss, out = run([], "go"); print(f"{n} turns: wall {w:.1f}s peak RSS {rss:.0f} MB out={out!r}")
w, rss, out = run(["--continue"], "again"); print(f"--continue: wall {w:.1f}s peak RSS {rss:.0f} MB out={out[-120:]!r}")
