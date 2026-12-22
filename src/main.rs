mod network;
mod qr;

fn main() {
    println!("{:?}", network::local_addresses());
}
