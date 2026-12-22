// "Oxide map": corrosion flattened into eight cut layers, like a relief map.
precision highp float;
uniform vec2 r;   // canvas size in pixels
uniform vec2 m;   // pointer in pixels, origin bottom left; (-9000, -9000) when absent
uniform float t;  // seconds; start at 8.0 for the reference composition

float h(vec2 p) {
  p = fract(p * vec2(123.34, 456.21));
  p += dot(p, p + 45.32);
  return fract(p.x * p.y);
}
float n(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  f = f * f * f * (f * (f * 6. - 15.) + 10.);
  return mix(mix(h(i), h(i + vec2(1, 0)), f.x), mix(h(i + vec2(0, 1)), h(i + vec2(1, 1)), f.x), f.y);
}
float fb(vec2 p) {
  float a = .5, s = 0.;
  for (int i = 0; i < 6; i++) {
    s += a * n(p);
    p = mat2(1.6, 1.2, -1.2, 1.6) * p + 3.1;
    a *= .5;
  }
  return s;
}

float ox(vec2 p) {
  vec2 q = vec2(fb(p * 1.3), fb(p * 1.3 + 7.));
  return fb(p * 1.15 + 1.5 * q);
}
// Layer height at P: 0 (graphite, left) to 8 (bare steel, right).
float layer(vec2 P, vec2 p, vec2 pw, float asp) {
  float o = ox(P * .72 + vec2(9.1, 3.4) + pw + vec2(t * .004, 0));
  return (o - .32) * 17. + 6.2 * (p.x / asp - .56) + .8 * (p.y - .4);
}
void main() {
  vec2 p = gl_FragCoord.xy / r.y, M = m / r.y;
  float asp = r.x / r.y, dm = distance(p, M);
  vec2 pw = (p - M) * exp(-dm * dm * 16.) * .25;
  float x = layer(p, p, pw, asp), x2 = layer(p + vec2(-.008, .010), p, pw, asp);
  float q = clamp(floor(x), 0., 7.), q2 = clamp(floor(x2), 0., 7.);

  vec3 c = vec3(.085, .095, .105);
  c = mix(c, vec3(.125, .14, .155), step(1., q));
  c = mix(c, vec3(.19, .105, .085), step(2., q));
  c = mix(c, vec3(.33, .13, .075), step(3., q));
  c = mix(c, vec3(.52, .19, .075), step(4., q));
  c = mix(c, vec3(.74, .31, .11), step(5., q));
  c = mix(c, vec3(.88, .52, .26), step(6., q));
  c = mix(c, vec3(.78, .80, .80), step(7., q));
  c *= 1. - .42 * step(q + .5, q2);                          // shadow from the layer above
  c *= .93 + .14 * fb(p * 90.);                              // grain
  c += .05 * smoothstep(.1, .0, fract(x)) * step(1., q);     // cut edge

  // Darken the top strip for the header, then tone map.
  c *= mix(1., .42, smoothstep(.8, 1., p.y));
  c = c / (1. + c * .28);
  gl_FragColor = vec4(pow(max(c, 0.), vec3(.8)), 1.);
}
