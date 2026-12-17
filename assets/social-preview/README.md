# Social preview

`social-preview.png` (1280x640) is the GitHub social preview image: the repo's
Settings > General > Social preview. It is rendered from `social-preview.html`,
which uses the logo (`assets/Ferros_Logo_v3.png`), the TUI screenshot
(`website/public/demo-poster.jpg`) and the website's colours and fonts.

Re-render after changing the HTML (any Chromium browser works):

```sh
"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" --headless=new \
  --hide-scrollbars --force-device-scale-factor=1 --window-size=1280,640 \
  --allow-file-access-from-files \
  --screenshot="$PWD/assets/social-preview/social-preview.png" \
  "file://$PWD/assets/social-preview/social-preview.html"
```

The website uses the same image for link previews (`og:image`, `twitter:image`) from
`website/public/social-preview.png`. After re-rendering, copy it there too:

```sh
cp assets/social-preview/social-preview.png website/public/social-preview.png
```

GitHub has no API for this image; upload it by hand in the repo settings.
