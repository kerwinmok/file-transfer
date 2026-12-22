mod network;
mod qr;
mod storage;
mod transfers;

fn main() {
    println!("{:?}", network::local_addresses());
}
