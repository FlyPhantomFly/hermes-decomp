function a(n){let c=0;o:for(let i=0;i<n;i++){for(let j=0;j<n;j++){if(j>i)continue o;if(i+j>5)break o;c+=j+1;}}return c;} console.log(a(3),a(9));
