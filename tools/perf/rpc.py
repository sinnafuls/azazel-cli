"""RPC event throughput: stream a 200 KB reply (100 B deltas) through `azazel rpc`. Usage: rpc.py <azazel> [runs]"""
import os, sys, time, json, subprocess, statistics as st
exe = os.path.abspath(sys.argv[1]); runs = int(sys.argv[2]) if len(sys.argv) > 2 else 10
root = os.path.join(os.getcwd(), "tmp", "rpc"); home = os.path.join(root, "home"); proj = os.path.join(root, "p")
os.makedirs(os.path.join(proj, ".azazel"), exist_ok=True); os.makedirs(home, exist_ok=True)
text = ("lorem ipsum dolor sit amet " * 8 + "\n") * 960
ev = [{"type": "start"}] + [{"type": "text_delta", "index": 0, "delta": text[i:i+100]} for i in range(0, len(text), 100)]
ev.append({"type": "block_end", "index": 0, "block": {"type": "text", "text": text}})
sp = os.path.join(root, "s.json"); json.dump({"lead": [{"events": ev}] * 2}, open(sp, "w"))
env = {k: v for k, v in os.environ.items() if not k.endswith("_API_KEY")}; env.update(AZAZEL_HOME=home, AZAZEL_MOCK_SCRIPT=sp)
walls, nl, nb = [], 0, 0
for _ in range(runs):
    p = subprocess.Popen([exe, "--no-memory", "--set", "session.auto_name=false", "rpc", "--cwd", proj, "--mode", "auto"], env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE, cwd=proj)
    p.stdout.readline(); t = time.perf_counter()
    p.stdin.write(b'{"type":"prompt","id":"1","text":"go"}\n'); p.stdin.flush()
    nl = nb = 0
    for line in p.stdout:
        nl += 1; nb += len(line)
        if b'"type":"turn_end"' in line: break
    walls.append((time.perf_counter() - t) * 1000); p.stdin.close(); p.wait(timeout=20)
walls.sort(); print(f"rpc 200KB: median {st.median(walls):.0f} ms p90 {walls[max(0,int(len(walls)*.9)-1)]:.0f} min {walls[0]:.0f} max {walls[-1]:.0f}; {nl} lines, {nb/1024:.0f} KB out; last line {line[:100]!r}")
