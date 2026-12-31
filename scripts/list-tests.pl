#!/usr/bin/perl
# List the test functions of source files at one git revision, for scripts/score-pr.sh.
#
# Usage: perl scripts/list-tests.pl REV <paths   (one path per line)
#
# Prints one line per function or module, "KIND<TAB>FILE<TAB>LANG:NAME", where KIND is
#   test   a Rust fn with a #[test] attribute (or a path ending in ::test), or a
#          Swift XCTest method (a `func test...()` that is not private or static)
#   fn     any other named function
#   mod    a Rust `mod name;`, a module in a file of its own
#   odd    a Rust #[test] attribute whose function name could not be read (NAME is -)
# Comments and string literals do not count, so a commented-out test is not a
# test and neither is Rust source quoted in a test. #[ignore] and #[cfg] do not
# matter: such a test still exists. A path that is missing at REV has no functions.
# Exits nonzero if it could not read everything; its output is then not usable.
use strict;
use warnings;
use IPC::Open2;

my $rev = shift // die "usage: list-tests.pl REV <paths\n";
my $block = qr{(/\*(?:[^*/]++|\*(?!/)|/(?!\*)|(?-1))*+\*/)};
my $brackets = qr{(\[(?:[^\[\]]++|(?-1))*+\])};

# Blank out comments and the contents of literals, leftmost first.
sub strip_rust {
    my ($s) = @_;
    $s =~ s{//[^\n]*|$block|(?<![A-Za-z0-9_])(?:b|c)?r(\#*)".*?"\g2|"(?:[^"\\]++|\\.)*+"|'(?:\\(?:u\{[^\}]*\}|x..|.)|[^\\'\n][\x80-\xBF]*)'}
           {substr($&, 0, 1) eq '/' ? ' ' : '""'}gsex;
    return $s;
}

sub strip_swift {
    my ($s) = @_;
    $s =~ s{//[^\n]*|$block|(\#+)""".*?"""\g2|(\#+)".*?"\g3|"""(?:[^"\\]++|\\.|"(?!""))*+"""|"(?:[^"\\\n]++|\\.)*+"}
           {substr($&, 0, 1) eq '/' ? ' ' : '""'}gsex;
    return $s;
}

sub list_rust {
    my ($file, $s) = @_;
    my $is_test = qr{\#\s*\[\s*(?:\w+\s*::\s*)*test\s*[\](]};
    my $attributes = () = $s =~ /$is_test/g;
    my $tests = 0;
    while ($s =~ m{((?:\#\s*$brackets\s*)*+)(?:pub\b(?:\s*\([^)]*\))?\s*)?(?:(?:default|const|async|unsafe|safe|extern(?:\s*"")?)\s+)*+\bfn\s+(?:r\#)?(\w+)}g) {
        my ($attrs, $name) = ($1, $3);
        my $kind = $attrs =~ $is_test ? 'test' : 'fn';
        $tests++ if $kind eq 'test';
        print "$kind\t$file\trust:$name\n";
    }
    print "mod\t$file\trust:$1\n" while $s =~ /\bmod\s+(?:r\#)?(\w+)\s*;/g;
    print "odd\t$file\trust:-\n" for $tests + 1 .. $attributes;
}

sub list_swift {
    my ($file, $s) = @_;
    while ($s =~ m{^([^\n]*?)\bfunc\s+(\w+)\s*(\(\s*\))?}gm) {
        my ($before, $name, $no_args) = ($1, $2, $3);
        my $kind = $name =~ /^test/ && $no_args && $before !~ /\b(?:private|fileprivate|static|class\s*$)\b/ ? 'test' : 'fn';
        print "$kind\t$file\tswift:$name\n";
    }
}

my $pid = open2(my $from_git, my $to_git, 'git', 'cat-file', '--batch');
while (my $file = <STDIN>) {
    chomp $file;
    print {$to_git} "$rev:$file\n";
    my $header = <$from_git> // die "git cat-file ended early\n";
    next if $header =~ / missing$/;
    my ($size) = $header =~ / blob (\d+)$/ or die "unexpected git cat-file reply: $header";
    # The contents and the newline git adds.
    read($from_git, my $source, $size + 1) == $size + 1 or die "short read of $file\n";
    if ($file =~ /\.swift$/) { list_swift($file, strip_swift($source)) }
    else { list_rust($file, strip_rust($source)) }
}
close $to_git;
waitpid $pid, 0;
exit($? ? 1 : 0);
