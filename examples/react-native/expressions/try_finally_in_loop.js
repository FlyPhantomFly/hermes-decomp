function n(k){let s="";for(let i=0;i<k;i++){try{if(i%3===0)continue;s+=i;}finally{s+=".";}}return s;} console.log(n(6));
