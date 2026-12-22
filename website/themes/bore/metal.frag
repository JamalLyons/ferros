// "The bore": etched steel folds around an opening, the ring in the Ferros logo.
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

// Reflected studio lights.
float env(vec3 d) {
  float e = .1 + .22 * smoothstep(-.6, .9, d.y);
  e += 1.15 * smoothstep(.16, .0, abs(d.y - .42 + d.x * .25));
  e += .5 * smoothstep(.3, .0, abs(d.x - .55));
  e += .28 * smoothstep(.12, .0, abs(d.x + .5));
  return e;
}
// Height field: distance from the opening, warped by noise away from its rim.
float field(vec2 P, vec2 C, vec2 off) {
  float R = length(P - C);
  vec2 w = vec2(fb(P * 1.5 + vec2(0, t * .02)), fb(P * 1.5 + 5.));
  return R * .95 + .42 * (fb(P * 1.3 + 1.6 * w + off * 2.) - .5) * smoothstep(.12, .42, R);
}
void main() {
  vec2 p = gl_FragCoord.xy / r.y, M = m / r.y, e = vec2(.004, 0);
  float asp = r.x / r.y, dm = distance(p, M);
  // Center of the opening: right of the text on wide screens, above it on tall ones.
  vec2 C = asp > 1. ? vec2(.70 * asp, .52) : vec2(.6 * asp, .68);
  vec2 off = (p - M) * .22 * exp(-dm * dm * 9.);

  float a = field(p, C, off);
  vec2 g = vec2(field(p + e.xy, C, off) - a, field(p + e.yx, C, off) - a) / e.x;
  float w = a * 21., id = floor(w), u = fract(w);  // 21 folds per unit height
  float prof = smoothstep(0., .18, u) * smoothstep(1., .62, u);
  float edge = (smoothstep(.0, .22, u) - 1.) + smoothstep(.6, 1., u);
  float gl = length(g) + 1e-3;
  float br = n(vec2(dot(p, normalize(vec2(g.y, -g.x))) * 18., w * 9.));

  vec3 N = normalize(vec3(g / gl * edge * .95 - g * .16 + vec2(0., (br - .5) * .12), 1.));
  vec3 V = normalize(vec3((p - vec2(asp * .5, .5)) * .75, -1.));
  float s = env(reflect(V, N) + vec3(0, sin(t * .1) * .1, 0));

  float R = distance(p, C), r1 = h(vec2(id, 3.));
  vec3 st = mix(vec3(.34, .38, .42), vec3(.95, .98, 1.), r1);
  // Heat tint near the rim.
  st = mix(st, mix(vec3(.95, .55, .25), vec3(.55, .2, .1), r1), smoothstep(.34, .15, R + .12 * (fb(p * 3.) - .5)));
  vec3 c = st * (s * 1.15 + .07) * (.35 + .75 * prof) * (.85 + .25 * br);
  float left = smoothstep(.1 * asp, .66 * asp, p.x + .22 * (p.y - .3));
  c *= mix(.22, 1., smoothstep(.62, .25, R - .25 * left));
  c = mix(c, vec3(.012, .013, .015), smoothstep(.118, .114, R));    // opening
  c += vec3(1., .42, .14) * .8 * smoothstep(.010, .0, abs(R - .121)); // copper rim

  // Darken the top strip for the header, then tone map.
  c *= mix(1., .42, smoothstep(.8, 1., p.y));
  c = c / (1. + c * .28);
  gl_FragColor = vec4(pow(max(c, 0.), vec3(.8)), 1.);
}
