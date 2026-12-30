// Live dual-fisheye stitch for the DJI Osmo 360 (OpenOSV's lens model: Kannala-Brandt k1..k5,
// body->lens quaternion). Body axes: X right, Y forward (master lens), Z up.
// Lens frame: x right, y down, z optical axis.
//
// Extras on top of the plain stitch:
//  * levelling: a per-frame view->body rotation from the camera's attitude track
//  * exposure match: per-channel gains measured along the seam
//  * parallax: a per-longitude seam shift found by matching the two lenses along the seam
//  * mount mask: DJI's occlusion polygon for each lens
window.Stitch = (function(){
  const DEG = Math.PI / 180;
  const SEAM_BINS = 128;          // longitude bins around the seam
  const STRIP_ROWS = 16;          // samples across the seam per bin
  const STRIP_HALF = 3 * DEG;     // strip spans +-3 deg either side of the seam
  const SHIFTS = [];              // candidate seam shifts (total, split between the lenses)
  for (let d = -3; d <= 3.0001; d += 0.25) SHIFTS.push(d * DEG);

  const VS = `#version 300 es
in vec2 p; out vec2 uv; void main(){ uv=p; gl_Position=vec4(p,0.,1.); }`;

  const COMMON = `#version 300 es
precision highp float;
uniform sampler2D texS, texM, maskS, maskM, seamTex;
uniform mat3 RS, RM;            // body -> lens
uniform vec4 inS, inM;          // fx/W, fy/H, cx/W, cy/H in stream texture units
uniform float kS[5], kM[5];
uniform float thetaMax, edgeFeather, seamFeather;
const float PI = 3.14159265358979;
vec2 proj(vec3 d, vec4 intr, float k[5], out float theta){
  float rxy = length(d.xy);
  theta = atan(rxy, d.z);
  float t2 = theta*theta;
  float r = theta*(1.0 + t2*(k[0] + t2*(k[1] + t2*(k[2] + t2*(k[3] + t2*k[4])))));
  vec2 dir = rxy > 1e-9 ? d.xy / rxy : vec2(0.0);
  return intr.zw + intr.xy * r * dir;
}
// seam coordinates: s = angle from the seam plane (Y = 0) towards the master lens, phi = angle around Y
vec3 fromSeam(float phi, float s){ return vec3(cos(s)*cos(phi), sin(s), cos(s)*sin(phi)); }
`;

  const FS_VIEW = COMMON + `
in vec2 uv; out vec4 o;
uniform int mode;               // 0 = perspective view, 1 = full equirect
uniform float yaw, pitch, tf, aspect;
uniform mat3 RL;                // view/world -> body (levelling)
uniform vec3 gainS, gainM;
uniform float seamOn, maskOn;
uniform sampler2D gainTex;      // per-longitude colour difference along the seam (log master/slave, minus the global part)
uniform float localOn, twoBand, wideFeather, lodS, lodM;
uniform float forceLens;        // debug/test: -1 normal, 0 slave only, 1 master only
uniform vec4 mX;                // stream texcoord -> calibration-frame texcoord for the masks (slave mul/add, master mul/add)
float inside(vec2 t){ return step(0.0, t.x) * step(t.x, 1.0) * step(0.0, t.y) * step(t.y, 1.0); }
void main(){
  vec3 v;
  if (mode == 1) {
    float lon = uv.x * PI, lat = uv.y * PI * 0.5;
    v = vec3(sin(lon)*cos(lat), cos(lon)*cos(lat), sin(lat));
  } else {
    vec3 c = normalize(vec3(uv.x*tf*aspect, uv.y*tf, -1.0));      // x right, y up, -z forward
    float cp = cos(pitch), sp = sin(pitch);
    c = vec3(c.x, c.y*cp - c.z*sp, c.y*sp + c.z*cp);
    float cy = cos(yaw), sy = sin(yaw);
    c = vec3(c.x*cy + c.z*sy, c.y, -c.x*sy + c.z*cy);
    v = vec3(c.x, -c.z, c.y);
  }
  vec3 body = normalize(RL * v);
  // parallax: move each lens's sample along the seam normal by half the measured shift
  vec3 bS = body, bM = body;
  if (seamOn > 0.5) {
    float s = asin(clamp(body.y, -1.0, 1.0));
    float phi = atan(body.z, body.x);
    float shift = texture(seamTex, vec2(phi / (2.0*PI) + 0.5, 0.5)).r;
    float w = 1.0 - smoothstep(4.0*PI/180.0, 14.0*PI/180.0, abs(s));
    bS = fromSeam(phi, s - 0.5*shift*w);
    bM = fromSeam(phi, s + 0.5*shift*w);
  }
  float thS, thM, th0S, th0M;
  vec2 tS = proj(RS*bS, inS, kS, thS);
  vec2 tM = proj(RM*bM, inM, kM, thM);
  proj(RS*body, inS, kS, th0S); proj(RM*body, inM, kM, th0M);
  float covS = (1.0 - smoothstep(thetaMax - edgeFeather, thetaMax, thS)) * inside(tS);
  float covM = (1.0 - smoothstep(thetaMax - edgeFeather, thetaMax, thM)) * inside(tM);
  float mS = covS, mM = covM;
  if (maskOn > 0.5) { mS *= 1.0 - texture(maskS, tS*mX.x + mX.y).r; mM *= 1.0 - texture(maskM, tM*mX.z + mX.w).r; }
  float a = smoothstep(-seamFeather, seamFeather, th0S - th0M);   // 1 where the master lens is nearer its axis
  if (forceLens > -0.5) a = forceLens;
  float wM = a * mM, wS = (1.0 - a) * mS;
  float sum = wM + wS;
  if (sum < 1e-3) { wM = a * covM; wS = (1.0 - a) * covS; sum = wM + wS; }
  if (sum < 1e-3) { wM = covM; wS = covS; sum = max(wM + wS, 1e-4); }
  vec3 cS = texture(texS, tS).rgb * gainS;
  vec3 cM = texture(texM, tM).rgb * gainM;
  vec3 lS = textureLod(texS, tS, lodS).rgb * gainS;     // broad brightness (a few degrees of blur)
  vec3 lM = textureLod(texM, tM, lodM).rgb * gainM;
  if (localOn > 0.5) {
    // match the lenses region by region: full strength at the seam, fading out ~30 deg away
    float s0 = asin(clamp(body.y, -1.0, 1.0));
    float ph = atan(body.z, body.x);
    vec3 res = texture(gainTex, vec2(ph / (2.0*PI) + 0.5, 0.5)).rgb;
    float f = 1.0 - smoothstep(6.0*PI/180.0, 30.0*PI/180.0, abs(s0));
    vec3 gS = exp(0.5 * res * f), gM = exp(-0.5 * res * f);
    cS *= gS; lS *= gS; cM *= gM; lM *= gM;
  }
  vec3 col = (cS*wS + cM*wM) / sum;
  if (twoBand > 0.5 && forceLens < -0.5) {
    // fine detail switches lenses across the narrow seam; broad brightness blends across a wide band
    float both = min(mS, mM);
    float aW = mix(a, smoothstep(-wideFeather, wideFeather, th0S - th0M), both);
    vec3 two = mix(lS, lM, aW) + mix(cS - lS, cM - lM, a);
    col = mix(col, max(two, 0.0), both);
  }
  o = vec4(col, 1.0);
}`;

  // Analysis strip: column = longitude bin; rows = (shift candidate, lens, row across the seam).
  const FS_STRIP = COMMON + `
out vec4 o;
uniform float shifts[${SHIFTS.length}];
void main(){
  int col = int(gl_FragCoord.x), row = int(gl_FragCoord.y);
  int r = row % ${STRIP_ROWS};
  int lens = (row / ${STRIP_ROWS}) % 2;
  int j = row / (${STRIP_ROWS} * 2);
  float phi = (float(col) + 0.5) / ${SEAM_BINS}.0 * 2.0 * PI - PI;
  float s = -${STRIP_HALF} + 2.0 * ${STRIP_HALF} * (float(r) + 0.5) / ${STRIP_ROWS}.0;
  float sh = shifts[j];
  float th;
  vec3 c;
  if (lens == 0) c = textureLod(texS, proj(RS*fromSeam(phi, s - 0.5*sh), inS, kS, th), 0.0).rgb;   // full res: strip derivatives are meaningless
  else           c = textureLod(texM, proj(RM*fromSeam(phi, s + 0.5*sh), inM, kM, th), 0.0).rgb;
  o = vec4(c, 1.0);
}`;

  function quatMat(q){ // q = [w,x,y,z]; returns column-major mat3 of R(q)
    const [w,x,y,z] = q;
    const r = [1-2*(y*y+z*z), 2*(x*y-w*z), 2*(x*z+w*y),
               2*(x*y+w*z), 1-2*(x*x+z*z), 2*(y*z-w*x),
               2*(x*z-w*y), 2*(y*z+w*x), 1-2*(x*x+y*y)];
    return new Float32Array([r[0],r[3],r[6], r[1],r[4],r[7], r[2],r[5],r[8]]);
  }
  // Stream scale: 8K streams are the calibration frame itself; 6K is a verified crop of it.
  function intr(c, streamW, streamH){
    const calW = c.width || 3840;
    const s = streamW === calW ? 1 : (Math.abs(streamW - 3000) < 16 ? 0.794492 : streamW / calW);
    const cx = streamW/2 + (c.cx - calW/2) * s, cy = streamH/2 + (c.cy - calW/2) * s;
    return [c.fx*s/streamW, c.fy*s/streamH, cx/streamW, cy/streamH];
  }

  function create(gl, calib){
    const sh = (t,s) => { const x = gl.createShader(t); gl.shaderSource(x,s); gl.compileShader(x);
      if (!gl.getShaderParameter(x, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(x)); return x; };
    const link = fs => { const p = gl.createProgram(); gl.attachShader(p, sh(gl.VERTEX_SHADER, VS)); gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
      gl.linkProgram(p); if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p)); return p; };
    const progV = link(FS_VIEW), progA = link(FS_STRIP);
    const vao = gl.createVertexArray(); gl.bindVertexArray(vao);
    const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
    gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, 1,1]), gl.STATIC_DRAW);
    for (const p of [progV, progA]) { const a = gl.getAttribLocation(p, 'p'); if (a >= 0) { gl.enableVertexAttribArray(a); gl.vertexAttribPointer(a, 2, gl.FLOAT, false, 0, 0); } }
    const mk = (filter, wrapS) => { const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, filter); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, filter);
      gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, wrapS || gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE); return t; };
    const texS = mk(gl.LINEAR), texM = mk(gl.LINEAR);
    for (const t of [texS, texM]) { gl.bindTexture(gl.TEXTURE_2D, t); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR_MIPMAP_LINEAR); }
    const gainTex = mk(gl.LINEAR, gl.REPEAT);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA32F, SEAM_BINS, 1, 0, gl.RGBA, gl.FLOAT, new Float32Array(SEAM_BINS * 4));
    if (!gl.getExtension('OES_texture_float_linear')) { gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST); }
    const seamTex = mk(gl.LINEAR, gl.REPEAT);
    gl.texImage2D(gl.TEXTURE_2D, 0, gl.R32F, SEAM_BINS, 1, 0, gl.RED, gl.FLOAT, new Float32Array(SEAM_BINS));
    // R32F isn't filterable everywhere; fall back to nearest if linear float filtering is missing
    if (!gl.getExtension('OES_texture_float_linear')) { gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST); }

    // mount masks from DJI's occlusion polygons (pixel coords in the calibration frame)
    const maskTex = c => {
      const t = mk(gl.LINEAR); const N = 512;
      const cv = document.createElement('canvas'); cv.width = cv.height = N; const g = cv.getContext('2d');
      g.fillStyle = '#000'; g.fillRect(0, 0, N, N);
      const X = c.occX, Y = c.occY, calW = c.width || 3840;
      if (X && Y && X.length > 2) {
        g.filter = 'blur(3px)'; g.fillStyle = '#fff'; g.beginPath();
        for (let i = 0; i < X.length; i++) { const x = X[i]/calW*N, y = Y[i]/calW*N; i ? g.lineTo(x, y) : g.moveTo(x, y); }
        g.closePath(); g.fill();
      }
      gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, cv);
      return t;
    };
    const maskS = maskTex(calib.slave), maskM = maskTex(calib.master);

    // analysis framebuffer
    const AW = SEAM_BINS, AH = STRIP_ROWS * 2 * SHIFTS.length;
    const fbTex = mk(gl.NEAREST); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, AW, AH, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
    const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
    gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, fbTex, 0);
    gl.bindFramebuffer(gl.FRAMEBUFFER, null);
    const px = new Uint8Array(AW * AH * 4);

    let sizeS = [calib.slave.width||3840, calib.slave.width||3840], sizeM = [calib.master.width||3840, calib.master.width||3840];
    let pixS = 3840, pixM = 3840;   // actual texture widths (a preview copy is much smaller than the stream)
    const st = {
      gainS:[1,1,1], gainM:[1,1,1], seam:new Float32Array(SEAM_BINS), level:new Float32Array([1,0,0, 0,1,0, 0,0,1]),
      seamOn:true, maskOn:true, exposureOn:true, localOn:true, twoBand:true, lastAnalysis:null,
      local:new Float32Array(SEAM_BINS * 4),
    };
    const ident = new Float32Array([1,0,0, 0,1,0, 0,0,1]);
    function setCommon(p){
      const U = n => gl.getUniformLocation(p, n);
      gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, texS); gl.uniform1i(U('texS'), 0);
      gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_2D, texM); gl.uniform1i(U('texM'), 1);
      gl.activeTexture(gl.TEXTURE2); gl.bindTexture(gl.TEXTURE_2D, maskS); gl.uniform1i(U('maskS'), 2);
      gl.activeTexture(gl.TEXTURE3); gl.bindTexture(gl.TEXTURE_2D, maskM); gl.uniform1i(U('maskM'), 3);
      gl.activeTexture(gl.TEXTURE4); gl.bindTexture(gl.TEXTURE_2D, seamTex); gl.uniform1i(U('seamTex'), 4);
      gl.activeTexture(gl.TEXTURE5); gl.bindTexture(gl.TEXTURE_2D, gainTex); gl.uniform1i(U('gainTex'), 5);
      gl.uniformMatrix3fv(U('RS'), false, quatMat(calib.slave.q));
      gl.uniformMatrix3fv(U('RM'), false, quatMat(calib.master.q));
      gl.uniform4fv(U('inS'), intr(calib.slave, sizeS[0], sizeS[1]));
      gl.uniform4fv(U('inM'), intr(calib.master, sizeM[0], sizeM[1]));
      gl.uniform1fv(U('kS'), new Float32Array(calib.slave.k.slice(0,5)));
      gl.uniform1fv(U('kM'), new Float32Array(calib.master.k.slice(0,5)));
      gl.uniform1f(U('thetaMax'), 195.18/2*DEG); gl.uniform1f(U('edgeFeather'), 4*DEG); gl.uniform1f(U('seamFeather'), 1.5*DEG);
      return U;
    }

    // Measure exposure difference and per-longitude parallax along the seam from the current frames.
    function analyse(){
      gl.bindFramebuffer(gl.FRAMEBUFFER, fb); gl.viewport(0, 0, AW, AH);
      gl.useProgram(progA); gl.bindVertexArray(vao);
      const U = setCommon(progA);
      gl.uniform1fv(U('shifts'), new Float32Array(SHIFTS));
      gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      gl.readPixels(0, 0, AW, AH, gl.RGBA, gl.UNSIGNED_BYTE, px);
      gl.bindFramebuffer(gl.FRAMEBUFFER, null);
      const R = STRIP_ROWS, J = SHIFTS.length, j0 = SHIFTS.findIndex(v => Math.abs(v) < 1e-6);
      const at = (col, j, lens, r, ch) => px[(((j*2 + lens)*R + r) * AW + col) * 4 + ch];
      // exposure: compare unshifted strips, ignoring clipped / very dark pixels
      const sum = [[0,0,0],[0,0,0]]; let n = 0;
      for (let col = 0; col < AW; col++) for (let r = 0; r < R; r++) {
        let ok = true; const a = [], b = [];
        for (let ch = 0; ch < 3; ch++) { a.push(at(col, j0, 0, r, ch)); b.push(at(col, j0, 1, r, ch)); if (a[ch] < 12 || b[ch] < 12 || a[ch] > 245 || b[ch] > 245) ok = false; }
        if (!ok) continue;
        for (let ch = 0; ch < 3; ch++) { sum[0][ch] += a[ch]; sum[1][ch] += b[ch]; } n++;
      }
      if (n > 200 && st.exposureOn) {
        for (let ch = 0; ch < 3; ch++) {
          const ratio = Math.min(1.5, Math.max(0.67, sum[1][ch] / Math.max(1, sum[0][ch])));   // master / slave
          const g = Math.sqrt(ratio);
          st.gainS[ch] += (g - st.gainS[ch]) * 0.3; st.gainM[ch] += (1/g - st.gainM[ch]) * 0.3;
        }
      } else if (!st.exposureOn) { st.gainS = [1,1,1]; st.gainM = [1,1,1]; }
      // local: the same comparison per longitude bin, as a residual on top of the global gains (log space)
      if (st.exposureOn && st.localOn) {
        const raw = new Float32Array(AW * 3), wgt = new Float32Array(AW);
        for (let col = 0; col < AW; col++) {
          const sa = [0,0,0], sb = [0,0,0]; let m = 0;
          for (let r = 0; r < R; r++) {
            let ok = true; const a = [], b = [];
            for (let ch = 0; ch < 3; ch++) { a.push(at(col, j0, 0, r, ch)); b.push(at(col, j0, 1, r, ch)); if (a[ch] < 10 || b[ch] < 10 || a[ch] > 248 || b[ch] > 248) ok = false; }
            if (!ok) continue;
            for (let ch = 0; ch < 3; ch++) { sa[ch] += a[ch] * st.gainS[ch]; sb[ch] += b[ch] * st.gainM[ch]; } m++;
          }
          if (m >= 4) { for (let ch = 0; ch < 3; ch++) raw[col*3 + ch] = Math.log(Math.max(1, sb[ch]) / Math.max(1, sa[ch])); wgt[col] = m; }
        }
        // smooth around the seam (Gaussian over ~+-10 deg), filling bins with no usable pixels from their neighbours
        const SIG = 4, RAD = 10, LIM = Math.log(1.6);
        for (let col = 0; col < AW; col++) {
          const acc = [0,0,0]; let ws = 0;
          for (let k = -RAD; k <= RAD; k++) { const c = (col + k + AW) % AW; const w = Math.exp(-(k*k) / (2*SIG*SIG)) * wgt[c]; if (!w) continue;
            for (let ch = 0; ch < 3; ch++) acc[ch] += raw[c*3 + ch] * w; ws += w; }
          for (let ch = 0; ch < 3; ch++) {
            const target = ws > 0 ? Math.max(-LIM, Math.min(LIM, acc[ch] / ws)) : st.local[col*4 + ch] * 0.9;
            st.local[col*4 + ch] += (target - st.local[col*4 + ch]) * 0.3;
          }
        }
      } else st.local.fill(0);
      gl.activeTexture(gl.TEXTURE5); gl.bindTexture(gl.TEXTURE_2D, gainTex);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, SEAM_BINS, 1, gl.RGBA, gl.FLOAT, st.local);
      // parallax: per bin, the shift with the best normalised cross-correlation of luminance
      const lum = (col, j, lens, r) => 0.299*at(col,j,lens,r,0) + 0.587*at(col,j,lens,r,1) + 0.114*at(col,j,lens,r,2);   // NCC ignores gain
      const raw = new Float32Array(AW), conf = new Float32Array(AW);
      for (let col = 0; col < AW; col++) {
        let best = -2, bestJ = j0, zeroScore = -2, varA0 = 0;
        for (let j = 0; j < J; j++) {
          let ma = 0, mb = 0; const A = [], B = [];
          for (let r = 0; r < R; r++) { const x = lum(col,j,0,r), y = lum(col,j,1,r); A.push(x); B.push(y); ma += x; mb += y; }
          ma /= R; mb /= R;
          let sab = 0, saa = 0, sbb = 0;
          for (let r = 0; r < R; r++) { const x = A[r]-ma, y = B[r]-mb; sab += x*y; saa += x*x; sbb += y*y; }
          const ncc = (saa > 1 && sbb > 1) ? sab / Math.sqrt(saa*sbb) : -2;
          if (j === j0) { zeroScore = ncc; varA0 = saa / R; }
          if (ncc > best) { best = ncc; bestJ = j; }
        }
        // trust a shift only with real texture and a clear win over "no shift"
        const textured = varA0 > 20;
        if (textured && best > 0.6 && best - zeroScore > 0.05) { raw[col] = SHIFTS[bestJ]; conf[col] = 1; }
        else { raw[col] = 0; conf[col] = textured ? 0.5 : 0; }
      }
      // smooth around the seam (circular), then in time
      for (let col = 0; col < AW; col++) {
        let acc = 0, wsum = 0;
        for (let k = -2; k <= 2; k++) { const c = (col + k + AW) % AW; const w = (3 - Math.abs(k)) * (conf[c] + 0.15); acc += raw[c] * w; wsum += w; }
        const target = st.seamOn ? acc / wsum : 0;
        st.seam[col] += (target - st.seam[col]) * 0.35;
      }
      gl.activeTexture(gl.TEXTURE4); gl.bindTexture(gl.TEXTURE_2D, seamTex);
      gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, SEAM_BINS, 1, gl.RED, gl.FLOAT, st.seam);
      st.lastAnalysis = { exposureSamples:n, gainS: st.gainS.map(v => +v.toFixed(3)), gainM: st.gainM.map(v => +v.toFixed(3)),
        seamMaxDeg: +(Math.max(...st.seam.map(Math.abs)) / DEG).toFixed(2), confident: conf.filter(c => c === 1).length,
        localMaxPct: +((Math.exp(Math.max(...st.local.map(Math.abs))) - 1) * 100).toFixed(1) };
      return st.lastAnalysis;
    }

    return {
      st, SEAM_BINS, SHIFTS,
      upload(which, src, logical){   // logical: the lens stream's real size when src is a scaled copy
        const w = logical ? logical[0] : (src.displayWidth || src.videoWidth || src.naturalWidth || src.width);
        const h = logical ? logical[1] : (src.displayHeight || src.videoHeight || src.naturalHeight || src.height);
        gl.activeTexture(gl.TEXTURE0); gl.bindTexture(gl.TEXTURE_2D, which === 'S' ? texS : texM);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, src);
        gl.generateMipmap(gl.TEXTURE_2D);
        const pw = src.displayWidth || src.videoWidth || src.naturalWidth || src.width;
        if (which === 'S') { sizeS = [w, h]; pixS = pw; } else { sizeM = [w, h]; pixM = pw; }
      },
      analyse,
      draw(v){ // v = {mode, yaw, pitch, fov, aspect, level(Float32Array col-major) | null}
        gl.useProgram(progV); gl.bindVertexArray(vao);
        const U = setCommon(progV);
        gl.uniformMatrix3fv(U('RL'), false, v.level || ident);
        gl.uniform1i(U('mode'), v.mode|0);
        gl.uniform1f(U('yaw'), v.yaw||0); gl.uniform1f(U('pitch'), v.pitch||0);
        gl.uniform1f(U('tf'), Math.tan((v.fov||85)*Math.PI/360)); gl.uniform1f(U('aspect'), v.aspect||1);
        gl.uniform3fv(U('gainS'), st.exposureOn ? st.gainS : [1,1,1]);
        gl.uniform3fv(U('gainM'), st.exposureOn ? st.gainM : [1,1,1]);
        gl.uniform1f(U('seamOn'), st.seamOn ? 1 : 0);
        gl.uniform1f(U('localOn'), st.exposureOn && st.localOn ? 1 : 0);
        gl.uniform1f(U('twoBand'), st.twoBand ? 1 : 0);
        gl.uniform1f(U('wideFeather'), 5 * DEG);
        // ~1.7 deg of blur for the broad layer at any texture size (LOD 5 on a 3840 lens)
        gl.uniform1f(U('lodS'), Math.max(0, 5 - Math.log2(3840 / Math.max(64, pixS))));
        gl.uniform1f(U('lodM'), Math.max(0, 5 - Math.log2(3840 / Math.max(64, pixM))));
        gl.uniform1f(U('maskOn'), st.maskOn ? 1 : 0);
        gl.uniform1f(U('forceLens'), v.forceLens == null ? -1 : v.forceLens);
        // the masks are drawn in the 3840 calibration frame; 6K streams are a scaled crop of it
        const mx = (c, W) => { const calW = c.width || 3840; const sc = W === calW ? 1 : (Math.abs(W - 3000) < 16 ? 0.794492 : W / calW);
          const mul = W / (sc * calW); return [mul, 0.5 - mul / 2]; };
        gl.uniform4fv(U('mX'), [...mx(calib.slave, sizeS[0]), ...mx(calib.master, sizeM[0])]);
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);
      }
    };
  }

  // Levelling matrices from the attitude track (quaternions as stored: w,x,y,z, world->IMU).
  // IMU -> body axes: x_body = -y_imu, y_body = -x_imu, z_body = z_imu (found by matching verticals on real footage).
  // mode 'horizon': remove tilt every frame, follow the camera's heading with a smoothed yaw.
  function levelMatrices(att, sigmaFrames){
    const n = att.length / 4, out = new Float32Array(n * 9);
    const P = [[0,-1,0],[-1,0,0],[0,0,1]];
    const mul = (A, B) => A.map((r, i) => B[0].map((_, j) => r[0]*B[0][j] + r[1]*B[1][j] + r[2]*B[2][j]));
    const T = A => A[0].map((_, j) => A.map(r => r[j]));
    const rows = q => { const [w,x,y,z] = q;
      return [[1-2*(y*y+z*z), 2*(x*y-w*z), 2*(x*z+w*y)], [2*(x*y+w*z), 1-2*(x*x+z*z), 2*(y*z-w*x)], [2*(x*z-w*y), 2*(y*z+w*x), 1-2*(x*x+y*y)]]; };
    const bw = new Array(n), heading = new Float64Array(n), bwFlat = new Float32Array(n * 9), psiS = new Float64Array(n);
    for (let i = 0; i < n; i++) {
      const q = [att[i*4], att[i*4+1], att[i*4+2], att[i*4+3]];
      const Rbw = mul(mul(P, T(rows(q))), T(P));       // world -> body
      bw[i] = Rbw; bwFlat.set([...Rbw[0], ...Rbw[1], ...Rbw[2]], i * 9);   // row-major
      const f = [Rbw[1][0], Rbw[1][1], Rbw[1][2]];      // body forward expressed in world (row 1 of world->body)
      heading[i] = Math.atan2(f[0], f[1]);
    }
    for (let i = 1; i < n; i++) { let d = heading[i] - heading[i-1]; d -= 2*Math.PI*Math.round(d / (2*Math.PI)); heading[i] = heading[i-1] + d; }
    const sig = sigmaFrames || 15, rad = Math.ceil(sig * 3), kern = [];
    for (let k = -rad; k <= rad; k++) kern.push(Math.exp(-k*k/(2*sig*sig)));
    for (let i = 0; i < n; i++) {
      let acc = 0, ws = 0;
      for (let k = -rad; k <= rad; k++) { const j = Math.min(n-1, Math.max(0, i+k)); acc += heading[j] * kern[k+rad]; ws += kern[k+rad]; }
      const psi = acc / ws, c = Math.cos(psi), s = Math.sin(psi); psiS[i] = psi;
      const Rz = [[c, s, 0], [-s, c, 0], [0, 0, 1]];    // view -> world: forward (0,1,0) -> (sin psi, cos psi, 0)
      const M = mul(bw[i], Rz);                          // view -> body
      out.set([M[0][0], M[1][0], M[2][0], M[0][1], M[1][1], M[2][1], M[0][2], M[1][2], M[2][2]], i * 9);   // column-major
    }
    out.bw = bwFlat;     // world -> body per frame (row-major), for view lock
    out.psi = psiS;      // smoothed camera heading per frame
    return out;
  }
  // world->body (row-major) and heading for one attitude quaternion (w,x,y,z), same convention as levelMatrices
  function orientFromQuat(q){
    const [w,x,y,z] = q;
    const R = [[1-2*(y*y+z*z), 2*(x*y-w*z), 2*(x*z+w*y)], [2*(x*y+w*z), 1-2*(x*x+z*z), 2*(y*z-w*x)], [2*(x*z-w*y), 2*(y*z+w*x), 1-2*(x*x+y*y)]];
    // Rbw = P * R^T * P^T with P = [[0,-1,0],[-1,0,0],[0,0,1]]  (P swaps x/y and negates them)
    const Rt = (i, j) => R[j][i], pi = [1, 0, 2], ps = [-1, -1, 1];
    const bw = new Float32Array(9);
    for (let i = 0; i < 3; i++) for (let j = 0; j < 3; j++) bw[i*3 + j] = ps[i] * ps[j] * Rt(pi[i], pi[j]);
    return { bw, heading: Math.atan2(bw[3], bw[4]) };
  }
  // level/lock matrix: M = Rbw * Rz(psi), column-major
  function composeLevel(b, psi, outArr){
    const c = Math.cos(psi), s = Math.sin(psi);
    // M = Rbw * Rz(psi), Rz = [[c,s,0],[-s,c,0],[0,0,1]]; written column-major
    const m00 = b[0]*c - b[1]*s, m01 = b[0]*s + b[1]*c, m02 = b[2];
    const m10 = b[3]*c - b[4]*s, m11 = b[3]*s + b[4]*c, m12 = b[5];
    const m20 = b[6]*c - b[7]*s, m21 = b[6]*s + b[7]*c, m22 = b[8];
    outArr[0] = m00; outArr[1] = m10; outArr[2] = m20; outArr[3] = m01; outArr[4] = m11; outArr[5] = m21; outArr[6] = m02; outArr[7] = m12; outArr[8] = m22;
    return outArr;
  }
  function lockMatrix(level, f, psi, outArr){ return composeLevel(level.bw.subarray(f * 9, f * 9 + 9), psi, outArr); }

  return { create, quatMat, intr, levelMatrices, lockMatrix, orientFromQuat, composeLevel };
})();
