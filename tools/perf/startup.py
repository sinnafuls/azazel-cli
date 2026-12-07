"""Startup timings: --version, -p hi. Usage: python tools/perf/startup.py <azazel> [runs]"""
import os, subprocess, sys, time, statistics as st, tempfile, json
exe = sys.argv[1]; runs = int(sys.argv[2]) if len(sys.argv) > 2 else 20
root = os.path.join(os.getcwd(), "tmp", "startup"); home = os.path.join(root, "home"); proj = os.path.join(root, "p")
os.makedirs(os.path.join(proj, ".azazel"), exist_ok=True); os.makedirs(home, exist_ok=True)
script = os.path.join(root, "hi.json")
json.dump({"lead": [{"reply": {"text": "hi"}}] * (runs + 2)}, open(script, "w"))
env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}
env.update(AZAZEL_HOME=home, AZAZEL_MOCK_SCRIPT=script)
def run(args):
    t = time.perf_counter(); subprocess.run([exe] + args, env=env, capture_output=True, cwd=proj); return (time.perf_counter() - t) * 1000
def rep(name, f):
    f(); xs = sorted(f() for _ in range(runs))
    print(f"{name}: median {st.median(xs):.0f} ms p90 {xs[int(len(xs)*.9)-1]:.0f} min {xs[0]:.0f} max {xs[-1]:.0f}")
rep("--version", lambda: run(["--version"]))
rep("-p hi", lambda: run(["-p", "--mode", "auto", "--no-memory", "--set", "session.auto_name=false", "--cwd", proj, "hi"]))
