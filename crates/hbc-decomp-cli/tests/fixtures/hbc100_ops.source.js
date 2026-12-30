function kind(x) {
  var r = [];
  if (x == null) r.push("nullish");
  if (x != null) r.push("set");
  if (x?.y === undefined) r.push("noy");
  return r.join("+");
}
async function twice(x) {
  var a = await Promise.resolve(x);
  var b = await Promise.resolve(a + 1);
  return a + b;
}
var box = {
  v: 5,
  async grow(n) {
    var got = await Promise.resolve(n);
    var sum = got + this.v;
    return sum;
  },
};
print(kind(null), kind(undefined), kind(0), kind({ y: 1 }), kind(""));
twice(10).then((r) => print("twice", r));
box.grow(2).then((r) => print("grow", r));
