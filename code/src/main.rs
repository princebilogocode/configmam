fn main() {
    std::process::exit(cscode::cli::main(std::env::args().skip(1).collect()));
}
