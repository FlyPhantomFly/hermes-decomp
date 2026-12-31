// Source of patch_v96.hbc and patch_v99.hbc:
// hermesc -O -emit-binary -out patch_v99.hbc patch.source.js
// isMember and isAdmin compile to the same bytes, which the compiler stores once.
// wide has more registers than a small function header can count.
function isMember(x) { return x >= 100; }
function isAdmin(x) { return x >= 100; }
function guard(s) {
  try { if (s === "x") { throw new Error("boom"); } return "body " + s; } catch (e) { return "caught " + e.message; }
}
function color(c) {
  switch (c) { case 0: return "red"; case 1: return "orange"; case 2: return "yellow"; case 3: return "green";
    case 4: return "blue"; case 5: return "indigo"; case 6: return "violet"; case 7: return "black";
    case 8: return "white"; case 9: return "gray"; case 10: return "pink"; default: return "none"; }
}
function wide(a) {
  var v0=a+0,v1=a+1,v2=a+2,v3=a+3,v4=a+4,v5=a+5,v6=a+6,v7=a+7,v8=a+8,v9=a+9,v10=a+10,v11=a+11,v12=a+12,v13=a+13,v14=a+14,v15=a+15,v16=a+16,v17=a+17,v18=a+18,v19=a+19,v20=a+20,v21=a+21,v22=a+22,v23=a+23,v24=a+24,v25=a+25,v26=a+26,v27=a+27,v28=a+28,v29=a+29,v30=a+30,v31=a+31,v32=a+32,v33=a+33,v34=a+34,v35=a+35,v36=a+36,v37=a+37,v38=a+38,v39=a+39,v40=a+40,v41=a+41,v42=a+42,v43=a+43,v44=a+44,v45=a+45,v46=a+46,v47=a+47,v48=a+48,v49=a+49,v50=a+50,v51=a+51,v52=a+52,v53=a+53,v54=a+54,v55=a+55,v56=a+56,v57=a+57,v58=a+58,v59=a+59,v60=a+60,v61=a+61,v62=a+62,v63=a+63,v64=a+64,v65=a+65,v66=a+66,v67=a+67,v68=a+68,v69=a+69,v70=a+70,v71=a+71,v72=a+72,v73=a+73,v74=a+74,v75=a+75,v76=a+76,v77=a+77,v78=a+78,v79=a+79,v80=a+80,v81=a+81,v82=a+82,v83=a+83,v84=a+84,v85=a+85,v86=a+86,v87=a+87,v88=a+88,v89=a+89,v90=a+90,v91=a+91,v92=a+92,v93=a+93,v94=a+94,v95=a+95,v96=a+96,v97=a+97,v98=a+98,v99=a+99,v100=a+100,v101=a+101,v102=a+102,v103=a+103,v104=a+104,v105=a+105,v106=a+106,v107=a+107,v108=a+108,v109=a+109,v110=a+110,v111=a+111,v112=a+112,v113=a+113,v114=a+114,v115=a+115,v116=a+116,v117=a+117,v118=a+118,v119=a+119,v120=a+120,v121=a+121,v122=a+122,v123=a+123,v124=a+124,v125=a+125,v126=a+126,v127=a+127,v128=a+128,v129=a+129,v130=a+130,v131=a+131,v132=a+132,v133=a+133,v134=a+134,v135=a+135,v136=a+136,v137=a+137,v138=a+138,v139=a+139,v140=a+140,v141=a+141,v142=a+142,v143=a+143,v144=a+144,v145=a+145,v146=a+146,v147=a+147,v148=a+148,v149=a+149,v150=a+150,v151=a+151,v152=a+152,v153=a+153,v154=a+154,v155=a+155,v156=a+156,v157=a+157,v158=a+158,v159=a+159,v160=a+160,v161=a+161,v162=a+162,v163=a+163,v164=a+164,v165=a+165,v166=a+166,v167=a+167,v168=a+168,v169=a+169,v170=a+170,v171=a+171,v172=a+172,v173=a+173,v174=a+174,v175=a+175,v176=a+176,v177=a+177,v178=a+178,v179=a+179,v180=a+180,v181=a+181,v182=a+182,v183=a+183,v184=a+184,v185=a+185,v186=a+186,v187=a+187,v188=a+188,v189=a+189,v190=a+190,v191=a+191,v192=a+192,v193=a+193,v194=a+194,v195=a+195,v196=a+196,v197=a+197,v198=a+198,v199=a+199;
  var r = "none";
  try { if (a) throw new Error("x" + a); r = "kept " + v3; } catch (e) { r = "caught " + e.message; }
  return r + [v0,v1,v2,v3,v4,v5,v6,v7,v8,v9,v10,v11,v12,v13,v14,v15,v16,v17,v18,v19,v20,v21,v22,v23,v24,v25,v26,v27,v28,v29,v30,v31,v32,v33,v34,v35,v36,v37,v38,v39,v40,v41,v42,v43,v44,v45,v46,v47,v48,v49,v50,v51,v52,v53,v54,v55,v56,v57,v58,v59,v60,v61,v62,v63,v64,v65,v66,v67,v68,v69,v70,v71,v72,v73,v74,v75,v76,v77,v78,v79,v80,v81,v82,v83,v84,v85,v86,v87,v88,v89,v90,v91,v92,v93,v94,v95,v96,v97,v98,v99,v100,v101,v102,v103,v104,v105,v106,v107,v108,v109,v110,v111,v112,v113,v114,v115,v116,v117,v118,v119,v120,v121,v122,v123,v124,v125,v126,v127,v128,v129,v130,v131,v132,v133,v134,v135,v136,v137,v138,v139,v140,v141,v142,v143,v144,v145,v146,v147,v148,v149,v150,v151,v152,v153,v154,v155,v156,v157,v158,v159,v160,v161,v162,v163,v164,v165,v166,v167,v168,v169,v170,v171,v172,v173,v174,v175,v176,v177,v178,v179,v180,v181,v182,v183,v184,v185,v186,v187,v188,v189,v190,v191,v192,v193,v194,v195,v196,v197,v198,v199].length;
}
print(isMember(5), isAdmin(500), guard("y"), guard("x"), color(3), wide(0), wide(1));
