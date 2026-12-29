function a(xs){let t=0,c=0;for(const x of xs){if(x<0)continue;t+=x;c++;}return c?t/c:"empty";} console.log(a([1,-2,3]),a([]));
