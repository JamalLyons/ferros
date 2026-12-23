# Expands the `use` and `mod` items of one Rust file, for scripts/test-affected-engine.sh.
# Reads the file with its classes in front (`paste <classes> <file>`, classes from
# rust-lines.awk) and prints `<name it binds>\t<visibility>\t<full path>` per import, `*` for a glob.
BEGIN { FS = "\t" }
$1 != "U" { next }
{
    text = $4
    sub(/\/\/.*/, "", text)
    gsub(/^ +| +$/, "", text)
    item = item (item == "" ? "" : " ") text
    if (item ~ /;$/) {
        sub(/;$/, "", item)
        seen = "private"
        if (match(item, /^pub(\([^)]*\))? /)) { seen = "pub"; item = substr(item, RLENGTH + 1) }
        if (item ~ /^mod /) print substr(item, 5) "\t" seen "\t" item
        else expand("", substr(item, 5))
        item = ""
    }
}
# Prints every leaf of the use tree `tree` under the path `prefix`.
function expand(prefix, tree,    at, i, c, depth, from, inner, name) {
    gsub(/^ +| +$/, "", tree)
    if (tree == "") return
    at = index(tree, "{")
    if (at) {
        prefix = prefix substr(tree, 1, at - 1)
        inner = substr(tree, at + 1, length(tree) - at - 1)
        depth = 0
        from = 1
        for (i = 1; i <= length(inner); i++) {
            c = substr(inner, i, 1)
            if (c == "{") depth++
            else if (c == "}") depth--
            else if (c == "," && depth == 0) {
                expand(prefix, substr(inner, from, i - from))
                from = i + 1
            }
        }
        expand(prefix, substr(inner, from))
        return
    }
    tree = prefix tree
    name = tree
    if (tree ~ / as /) sub(/.* as /, "", name)
    else {
        sub(/::self$/, "", name)
        sub(/.*::/, "", name)
    }
    print name "\t" seen "\t" tree
}
