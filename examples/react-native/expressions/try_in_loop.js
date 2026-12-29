function n(k){let s="";for(let i=0;i<k;i++){try{if(i%3===0)continue;if(i===7)break;s+=i;if(i===5)throw i;}catch(e){s+="!"+e;}}return s;} console.log(n(10));
