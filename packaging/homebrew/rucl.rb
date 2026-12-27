class Rucl < Formula
  desc "High-performance, agent-native ANSI Common Lisp in safe Rust"
  homepage "https://github.com/gwangjinkim/rucl"
  license any_of: ["MIT", "Apache-2.0"]
  head "https://github.com/gwangjinkim/rucl.git", branch: "main"

  depends_on "rust" => :build

  def install
    system "cargo", "install", *std_cargo_args(path: "crates/rucl-cli")
  end

  test do
    assert_equal "42", shell_output("#{bin}/rucl -e '(+ 20 22)'").strip
  end
end
