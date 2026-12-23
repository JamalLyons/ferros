# Classifies every line of one rustfmt-formatted Rust file, for scripts/test-affected-engine.sh:
# prints `<class>\t<name>\t<block>` per input line, in order. Classes:
#   F  in the function <name>; a nested function belongs to the outermost one. <block> is
#      `pub` when other crates can call it
#   M  the same, in a trait impl whose header is on line <block>
#   R  the same, in a trait
#   V  the same, in an impl of a trait the compiler calls unasked (Drop, Deref, DerefMut)
#   C  in the `const fn` <name>, which may only ever run in the compiler
#   T  in a `#[cfg(test)]` module: only the crate's own unit tests see it
#   D  in the struct, enum or union <name>
#   K  in the constant, static or type alias <name>
#   A  an attribute that can change what the item, field or variant under it does
#   E  the derive of the traits <name>, comma separated
#   U  a `use` or `mod` item
#   H  an impl or trait header, or the braces of a block
#   N  outside a function: blank, a comment, or an attribute that changes no behaviour
#   I  anything else: a macro
# It reads indentation, not syntax. When a function does not end where rustfmt would put its
# brace, every line of the file becomes X, which the caller treats as "cannot tell".

function indent_of(s) { match(s, /^ */); return RLENGTH }
function put(class, name, block) { out[NR] = class "\t" name "\t" block }
function first_word(s) { sub(/[^A-Za-z0-9_].*/, "", s); return s }

BEGIN { block_at = -1; test_at = -1; item_at = -1; trait_class = "F" }

{
    text = $0
    at = indent_of(text)
    text = substr(text, at + 1)
    sub(/[ \t\r]+$/, "", text)
    # The item without its visibility.
    item = text
    sub(/^pub(\([^)]*\))? /, "", item)
}

in_fn {
    put(fn_class, fn_name, fn_block)
    if (text == "") next
    if (at < fn_at) confused = 1
    if (at > fn_at) next
    if (!fn_body) {
        if (text == "{") fn_body = 1
        else if (text ~ /[;}]$/) in_fn = 0
        else if (text ~ /\{$/) fn_body = 1
        else if (text !~ /^(\)|->|where)/) confused = 1
    } else if (text ~ /^\}/) in_fn = 0
    else if (item ~ /^(fn|impl|mod|use|struct|enum|trait|const|static|#\[)/) confused = 1
    next
}

test_at >= 0 {
    put("T")
    if (at == test_at && text ~ /^\}/) test_at = -1
    next
}

in_use {
    put("U")
    if (text ~ /;$/) in_use = 0
    next
}

# Inside a type or a constant, up to its closing line.
item_at >= 0 {
    if (text ~ /^#\[/) put("A")
    else put(item_class, item_name)
    if ((at == item_at && text ~ /([;}]|^\)[^{]*;)$/) || (item_wrapped && at == item_at + 4 && text ~ /;$/)) item_at = -1
    next
}

text == "" || text ~ /^\/\// { put("N"); next }

text ~ /^#\[cfg\(test\)\]$/ { put("A"); after_cfg_test = 1; next }

after_cfg_test && item ~ /^mod [a-z0-9_]+( \{)?$/ {
    after_cfg_test = 0
    test_at = at
    out[NR - 1] = "T\t\t"
    put("T")
    next
}
{ after_cfg_test = 0 }

# Diagnostics and rustdoc read these.
text ~ /^#\[(allow|expect|must_use|doc)[^A-Za-z0-9_].*\]$/ { put("N"); next }
text ~ /^#\[derive\(.*\)\]$/ {
    item = substr(text, 10, length(text) - 11)
    gsub(/ /, "", item)
    put("E", item)
    next
}
text ~ /^#\[.*\]$/ { put("A"); next }

item ~ /^(use |mod [a-z0-9_]+;)/ {
    put("U")
    if (text !~ /;$/) in_use = 1
    next
}

item ~ /^((default|const|async|unsafe|safe) |extern ("[^"]*" )?)*fn [A-Za-z0-9_]+/ {
    before = item
    sub(/fn [A-Za-z0-9_].*/, "", before)
    fn_name = first_word(substr(item, length(before) + 4))
    fn_at = at
    fn_class = block_at >= 0 ? trait_class : "F"
    fn_block = fn_class == "M" ? block_line : text ~ /^pub / ? "pub" : ""
    if (before ~ /const /) fn_class = "C"
    put(fn_class, fn_name, fn_block)
    fn_body = text ~ /\{$/
    in_fn = text !~ /[;}]$/
    next
}

item ~ /^(unsafe )?(impl[ <]|trait )/ {
    put("H")
    block_at = at
    block_line = NR
    header = text
    in_header = text !~ /[{}]$/
    trait_class = item ~ /^(unsafe )?trait / ? "R" : "F"
    if (!in_header) end_header()
    if (text ~ /\}$/) block_at = -1
    next
}

in_header {
    put("H")
    header = header " " text
    if (text ~ /[{}]$/) {
        in_header = 0
        end_header()
    }
    next
}

function end_header() {
    if (trait_class == "R") return
    # `for<'a>` in a bound is not `impl Trait for Type`.
    if (header ~ / (Drop|Deref|DerefMut) for /) trait_class = "V"
    else if (header ~ / for /) trait_class = "M"
}

item ~ /^(struct|enum|union) / || item ~ /^(const|static|type) / {
    item_class = item ~ /^[seu][tn][rui]/ && item !~ /^static / ? "D" : "K"
    item_name = item
    sub(/^(struct|enum|union|const|static|type) (mut )?/, "", item_name)
    item_name = first_word(item_name)
    put(item_class, item_name)
    item_wrapped = text ~ /=$/
    if (text !~ /[;}]$/) item_at = at
    next
}

text ~ /^[{}]$/ {
    put("H")
    if (at == block_at && text == "}") block_at = -1
    next
}

{ put("I") }

END {
    if (in_fn || test_at >= 0 || item_at >= 0 || in_use || in_header) confused = 1
    for (i = 1; i <= NR; i++) print (confused ? "X\t\t" : out[i])
}
