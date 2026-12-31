// Source of paths_v96.hbc, paths_v98.hbc and paths_v99.hbc:
// hermesc -O -emit-binary -out paths_v99.hbc paths.source.js
// paths_v100.hbc: the same command with a hermesc of static_h 64d47e223980.
function literals() { return { a: 1, b: undefined, c: "x", d: null, e: true }; }
function sharedTail(m) {
  const log = [];
  try { log.push("t"); if (m) throw new Error("x"); } catch (e) { log.push(e.message); }
  log.push("end");
  return log.join();
}
function fallthrough(x) {
  let o = "";
  switch (x) { case 0: o += "zero"; break; case 1: o += "one"; case 2: o += "two"; break; case 3: o += "three"; break; default: o += "many"; }
  return o + ",";
}
function readBeforeStore(a) { const old = a.n; a.n = "new"; return old + a.n; }
function buildInLoop(xs) { let s = ""; for (let i = 0; i < xs.length; i++) { if (xs[i] < 0) continue; s += xs[i]; } return s; }
function twoLarge(k) { return [k, 123456789012345678901234567890n]; }
print(literals(), sharedTail(1), fallthrough(1), readBeforeStore({ n: "o" }), buildInLoop([1, 2]), twoLarge(1));
