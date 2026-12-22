# Social preview

`social-preview.png` (1280x640) is the GitHub social preview image: the repo's
Settings > General > Social preview. It is rendered from `social-preview.html`,
which repeats the landing page's hero: the theme's art
(`website/themes/bore/desktop.png`), the small logo (`website/public/favicon.svg`),
the headline, and the website's colours and fonts. When any of those change,
change it here too.

Re-render after changing the HTML (Chrome; Brave's `--screenshot` hangs
without writing the file):

```sh
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new \
  --hide-scrollbars --force-device-scale-factor=1 --window-size=1280,640 \
  --allow-file-access-from-files \
  --screenshot="$PWD/assets/social-preview/social-preview.png" \
  "file://$PWD/assets/social-preview/social-preview.html"
```

Then reduce it to 256 colours. GitHub refuses images over 1 MB, and the art is
over that in full colour (`brew install pngquant`):

```sh
pngquant --force --ext .png 256 assets/social-preview/social-preview.png
```

The website uses the same image for link previews (`og:image`, `twitter:image`) from
`website/public/social-preview.png`. After re-rendering, copy it there too:

```sh
cp assets/social-preview/social-preview.png website/public/social-preview.png
```

Also change the `?v=` value of `shareImage` in `website/src/data/site.ts`. Discord,
X and other sites cache the image by URL and keep showing the old one otherwise.

GitHub has no API for this image; upload it by hand in the repo settings.
