fn main() -> anyhow::Result<()> {
    my_memory::cli::run(std::env::args_os().skip(1))
}
