#!/bin/sh
# Renders the terminal captures of the docs and the landing page: tools/demo/capture/screens/
# <name>.tape -> docs/guide/images/<name>.webp. Needs vhs and cwebp (brew install vhs webp)
# and a release build of ferros on PATH (README.md). `sh tools/demo/capture/screens.sh [name...]`
set -eu
here=$(cd "$(dirname "$0")" && pwd)
demo=$(dirname "$here")
images=$here/../../../docs/guide/images
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$images" "$work/config"
export XDG_CONFIG_HOME="$work/config" FERROS_HISTORY="$work/history" PS1='$ '
unset NO_COLOR FERROS_ASCII || true
[ $# -gt 0 ] || set -- $(cd "$here/screens" && ls ./*.tape | sed 's|^\./||; s|\.tape$||; /^common$/d')
cargo build -q --manifest-path "$demo/Cargo.toml"
cargo build -q --manifest-path "$here/dispatch/Cargo.toml"
for name; do
    if [ "$name" = tui-walkthrough ]; then
        # The page's own first code block writes and builds the example project.
        mkdir -p "$work/walkthrough"
        awk '/^```sh$/ { on = 1; next } /^```$/ { if (on) exit } on' "$here/../../../docs/guide/walkthrough.md" |
            sed "s|^FERROS_DEMO=.*|FERROS_DEMO=$work/walkthrough|" | sh 2> /dev/null
    fi
    {
        echo "Output $name.gif"
        cat "$here/screens/common.tape"
        sed -e "s|{{DEMO}}|$demo|" -e "s|{{HERE}}|$here|" -e "s|{{WORK}}|$work|" -e "s|{{OUT}}|$name.png|" "$here/screens/$name.tape"
    } > "$work/$name.tape"
    (cd "$work" && vhs "$name.tape" > "$name.log" 2>&1) || { tail -n 60 "$work/$name.log" >&2; exit 1; }
    cwebp -quiet -q 82 -sharp_yuv "$work/$name.png" -o "$images/$name.webp"
    echo "wrote docs/guide/images/$name.webp"
done
