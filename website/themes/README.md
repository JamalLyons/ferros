# Site themes

Source data for the website's visual themes. Nothing here is built or published; the site copies what it uses.

| Theme | Status |
| --- | --- |
| [`bore/`](bore/) | Active: the direction for the landing page and docs |
| [`oxide-map/`](oxide-map/) | Alternate, kept so it can be tried or switched to later |

Each theme has:

- `theme.json`: dark and light color tokens, fonts, and how to run the art. Text tokens pass WCAG AA on `bg`, `surface` and `raised`. `accentFill` is for shapes, not small text.
- `metal.frag`: the WebGL 1 fragment shader for the art. Uniforms are documented at the top.
- `desktop.png` (1440x900) and `phone.png` (390x844): the art alone, still, at `t = 8`.

Preview the live art from this directory with `python3 -m http.server 8123`, then open `http://localhost:8123/preview.html?theme=bore` or `?theme=oxide-map`.

Both themes use the same token names. The site picks one in [`theme.mjs`](../theme.mjs); that value is all a switch changes.
