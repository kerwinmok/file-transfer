mod network;
mod qr;
mod server;
mod storage;
mod transfers;

fn main() {
    println!("{:?}", network::local_addresses());
}
