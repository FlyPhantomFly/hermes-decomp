function d(o,k){const r=delete o.x;const q=delete o[k];return [r,q,"x" in o,k in o].join();} console.log(d({x:1,y:2,z:3},"y"));
