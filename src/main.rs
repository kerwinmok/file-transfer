mod network;
mod qr;
mod storage;

fn main() {
    println!("{:?}", network::local_addresses());
}
