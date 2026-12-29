fn main() {
    // started by an agent that can only run a local program, not by a person
    if std::env::args().nth(1).as_deref() == Some(burrowser_lib::BRIDGE_ARG) {
        return burrowser_lib::run_bridge();
    }
    burrowser_lib::run()
}
