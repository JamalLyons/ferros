class Ferros < Formula
  desc "Standalone source-level debugger for Rust programs on macOS"
  homepage "https://ferros.jamallyons.com"
  url "https://github.com/JamalLyons/ferros/archive/refs/tags/0.1.0-beta.1.tar.gz"
  sha256 "5652fba6da7120804bd0e74a4413430cdf6be0424d2eeeb1f4a91a7eef7f1a03"
  license "Apache-2.0"
  head "https://github.com/JamalLyons/ferros.git", branch: "trunk"

  depends_on "rust" => :build
  depends_on arch: :arm64
  depends_on :macos

  def install
    # rust-toolchain.toml pins the exact toolchain for contributors; Homebrew's rust
    # satisfies the workspace rust-version, so build with it instead.
    rm "rust-toolchain.toml"
    # `ferros report` prints the commit it was built from. The release tarball has no git
    # metadata, so name the tag's commit here; the tap sync workflow rewrites it per release.
    ENV["FERROS_GIT_COMMIT"] = build.head? ? Utils.git_head : "91638667ad491b3b1d3a8564ded09d9604355adf"
    system "cargo", "install", *std_cargo_args(path: "crates/ferros")

    # macOS only lets a process debug another when it holds this entitlement. The binary is
    # built locally, so it has no quarantine flag and an ad-hoc signature is enough.
    system "codesign", "--force", "--sign", "-",
           "--entitlements", "crates/ferros-macos/ferros.entitlements",
           bin/"ferros"

    # The MCP server (issue #1069) runs the signed `ferros` beside it for every session, so it
    # needs no entitlement of its own. Releases before the crate existed have no
    # crates/ferros-mcp; drop this check once the published tarball has it.
    return unless File.exist?("crates/ferros-mcp/Cargo.toml")

    system "cargo", "install", *std_cargo_args(path: "crates/ferros-mcp")
  end

  def caveats
    <<~EOS
      Run this first to check that ferros can debug other processes:
        ferros report
      Every line under `checks:` should say `pass`. If one fails, run the `fix:`
      command it prints (on a new Mac, Developer Mode is off until you run
      `sudo DevToolsSecurity -enable`), then run `ferros report` again.
      Editors need the absolute path to the binary for DAP:
        #{opt_bin}/ferros
      MCP clients (coding agents) start the MCP server by its absolute path:
        #{opt_bin}/ferros-mcp
      To remove logs, caches, and saved session state before uninstalling
      (`ferros clean` ships after 0.1.0-beta.1):
        ferros clean                  # keeps ~/.config/ferros/config.toml
        ferros clean --include-config # also removes config.toml
    EOS
  end

  test do
    assert_equal "ferros #{version}\n", shell_output("#{bin}/ferros --version")
    entitlements = shell_output("codesign -d --entitlements - #{bin}/ferros 2>&1")
    assert_match "com.apple.security.cs.debugger", entitlements
    if (bin/"ferros-mcp").exist?
      assert_equal "ferros-mcp #{version}\n", shell_output("#{bin}/ferros-mcp --version")
    end
  end
end
