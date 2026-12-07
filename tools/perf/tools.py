"""Tool timings via scripted tool calls (wall of `-p` minus a no-tool baseline).
Usage: python tools/perf/tools.py <azazel> <tree-dir> [runs]; tree-dir is the project searched; a 50 MB file is generated in it."""
import os, sys, time, json, subprocess, statistics as st, shutil
exe = os.path.abspath(sys.argv[1]); tree = os.path.abspath(sys.argv[2]); runs = int(sys.argv[3]) if len(sys.argv) > 3 else 10
root = os.path.join(os.getcwd(), "tmp", "tools"); home = os.path.join(root, "home"); os.makedirs(home, exist_ok=True)
os.makedirs(os.path.join(tree, ".azazel"), exist_ok=True)
big = os.path.join(tree, "perf_big.txt")
with open(big, "w") as f:
    line = "the quick brown fox jumps over the lazy dog 0123456789\n"
    for _ in range(50 * 1024 * 1024 // len(line)): f.write(line)
env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}; env["AZAZEL_HOME"] = home
cases = {
 "baseline(no tool)": None,
 "grep fn main": ("grep", {"pattern": "fn main", "limit": 50}),
 "grep regex \w+Error": ("grep", {"pattern": "\w+Error\b", "mode": "count"}),
 "glob **/*.rs": ("glob", {"pattern": "**/*.rs"}),
 "read 50MB file": ("read", {"path": "perf_big.txt"}),
 "read 50MB offset 400000": ("read", {"path": "perf_big.txt", "offset": 400000, "limit": 200}),
 "ls tree": ("read", {"path": "."}),
 "edit 50MB": ("edit", {"path": "perf_big.txt", "edits": [{"old": "lazy dog 0123456789", "new": "lazy cat 0123456789", "replace_all": False}]}),
}
res = {}
for name, c in cases.items():
    steps = [{"reply": {"tool_calls": [{"id": "c1", "name": c[0], "input": c[1]}]}} if c else {"reply": {"text": "x"}}, {"reply": {"text": "ok"}}]
    sp = os.path.join(root, "s.json"); json.dump({"lead": steps}, open(sp, "w"))
    e = dict(env, AZAZEL_MOCK_SCRIPT=sp); xs = []
    for i in range(runs + 1):
        if name.startswith("edit"):
            with open(big, "r+") as f: f.seek(0); f.write("the quick brown fox jumps over the lazy dog 0123456789\n")
        t = time.perf_counter(); r = subprocess.run([exe, "-p", "--mode", "auto", "--no-memory", "--set", "session.auto_name=false", "--cwd", tree, "go"], env=e, capture_output=True, cwd=tree)
        xs.append((time.perf_counter() - t) * 1000)
    xs = sorted(xs[1:]); res[name] = xs
    print(f"{name}: median {st.median(xs):.0f} ms p90 {xs[max(0,int(len(xs)*.9)-1)]:.0f} min {xs[0]:.0f} max {xs[-1]:.0f}  out={r.stdout[-40:]!r}")
os.remove(big)
