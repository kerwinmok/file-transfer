use std::fs;
use std::net::SocketAddr;
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::storage::Store;

struct Pc {
    app: Arc<App>,
    address: SocketAddr,
    folder: tempfile::TempDir,
}

impl Pc {
    fn start() -> Self {
        let folder = tempfile::tempdir().unwrap();
        let app = Arc::new(App::new(Store::open(folder.path().into()).unwrap()));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(serve(app.clone(), listener, Door::LocalNetwork));
        Self {
            app,
            address,
            folder,
        }
    }

    /// Opens a request and leaves the body unfinished unless all of it is given.
    async fn open(&self, key: &str, request: &str, length: usize, body: &[u8]) -> TcpStream {
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        let head = format!(
            "{request} HTTP/1.1\r\nhost: pc\r\nx-key: {key}\r\nx-device: d\r\nconnection: close\r\n\
             content-type: application/json\r\ncontent-length: {length}\r\n\r\n"
        );
        // in one go, because closing on a body that arrives late loses the answer
        let whole = [head.as_bytes(), body].concat();
        stream.write_all(&whole).await.unwrap();
        stream
    }

    async fn send(&self, request: &str, body: &[u8]) -> (u16, serde_json::Value) {
        reply(self.open(&self.app.key, request, body.len(), body).await).await
    }

    /// Offers a file and accepts it, like pressing the button in the window.
    async fn start_upload(&self, name: &str, size: usize) -> (u16, serde_json::Value) {
        let (status, body) = self.offer(name, size).await;
        if status != 200 {
            return (status, body);
        }
        let id = body["id"].as_str().unwrap();
        self.app.accept(&self.app.transfers.find(id, "d").unwrap());
        self.send(&format!("GET /api/uploads/{id}"), b"").await
    }

    async fn offer(&self, name: &str, size: usize) -> (u16, serde_json::Value) {
        let new = serde_json::json!({"name": name, "size": size, "modified": 0});
        self.send("POST /api/uploads", new.to_string().as_bytes())
            .await
    }

    async fn put(&self, id: &str, offset: usize, body: &[u8]) -> (u16, serde_json::Value) {
        self.send(&format!("PUT /api/uploads/{id}?offset={offset}"), body)
            .await
    }

    async fn wait_until_done(&self, id: &str) {
        // the antivirus can take several seconds on a busy pc
        for _ in 0..6000 {
            match self.app.transfers.find(id, "d").unwrap().status() {
                Status::Done(_) => return,
                Status::Failed(problem) => panic!("{problem}"),
                _ => tokio::time::sleep(Duration::from_millis(10)).await,
            }
        }
        panic!("never finished");
    }

    async fn wait_until_received(&self, id: &str, amount: u64) {
        for _ in 0..200 {
            if self.app.transfers.find(id, "d").unwrap().received() == amount {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("never received {amount} bytes");
    }

    fn saved(&self, name: &str) -> Vec<u8> {
        fs::read(self.folder.path().join(name)).unwrap()
    }

    fn partials(&self) -> usize {
        fs::read_dir(self.folder.path().join(".partial")).map_or(0, Iterator::count)
    }
}

async fn reply(mut stream: TcpStream) -> (u16, serde_json::Value) {
    let mut text = String::new();
    stream.read_to_string(&mut text).await.unwrap();
    let status = text[9..12].parse().unwrap();
    let body = text.split_once("\r\n\r\n").unwrap().1;
    (status, serde_json::from_str(body).unwrap_or_default())
}

fn id_of(started: &(u16, serde_json::Value)) -> String {
    assert_eq!(started.0, 200, "{}", started.1);
    started.1["id"].as_str().unwrap().into()
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_a_file_sent_in_pieces() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("photo.jpg", 10).await);
    let (status, body) = pc.put(&id, 0, b"hello").await;
    assert_eq!((status, body["received"].as_u64()), (200, Some(5)));
    assert!(!pc.folder.path().join("photo.jpg").exists());
    let (status, body) = pc.put(&id, 5, b"world").await;
    assert_eq!((status, body["received"].as_u64()), (200, Some(10)));
    pc.wait_until_done(&id).await;
    assert_eq!(pc.saved("photo.jpg"), b"helloworld");
    assert_eq!(pc.partials(), 0);

    // a phone that missed the last answer asks again instead of resending
    let (_, body) = pc.send(&format!("GET /api/uploads/{id}"), b"").await;
    assert_eq!(body["state"], "done");
}

#[tokio::test(flavor = "multi_thread")]
async fn rejects_requests_without_the_key() {
    let pc = Pc::start();
    for key in ["", "wrong", &"0".repeat(32)] {
        for request in [
            "GET /api/hello",
            "POST /api/uploads",
            "PUT /api/uploads/x?offset=0",
        ] {
            assert_eq!(reply(pc.open(key, request, 0, b"").await).await.0, 401);
        }
    }
    assert!(!pc.app.transfers.phone_connected());
    assert_eq!(pc.send("GET /api/hello", b"").await.0, 204);
    assert!(pc.app.transfers.phone_connected());
}

#[tokio::test(flavor = "multi_thread")]
async fn keeps_what_arrived_before_the_connection_dropped() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 10).await);
    let stream = pc
        .open(
            &pc.app.key,
            &format!("PUT /api/uploads/{id}?offset=0"),
            10,
            b"0123",
        )
        .await;
    pc.wait_until_received(&id, 4).await;
    drop(stream);

    let again = pc.start_upload("a.bin", 10).await;
    assert_eq!(id_of(&again), id);
    assert_eq!(again.1["received"], 4);
    assert_eq!(pc.put(&id, 4, b"456789").await.0, 200);
    pc.wait_until_done(&id).await;
    assert_eq!(pc.saved("a.bin"), b"0123456789");
}

#[tokio::test(flavor = "multi_thread")]
async fn newer_request_takes_over_from_a_stuck_one() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 10).await);
    let stuck = pc
        .open(
            &pc.app.key,
            &format!("PUT /api/uploads/{id}?offset=0"),
            10,
            b"0123",
        )
        .await;
    pc.wait_until_received(&id, 4).await;
    let (status, body) = pc.put(&id, 4, b"456789").await;
    assert_eq!((status, body["received"].as_u64()), (200, Some(10)));
    pc.wait_until_done(&id).await;
    assert_eq!(pc.saved("a.bin"), b"0123456789");
    drop(stuck);
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_the_right_offset_instead_of_corrupting() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 6).await);
    pc.put(&id, 0, b"abc").await;
    for wrong in [0, 5] {
        let (status, body) = pc.put(&id, wrong, b"x").await;
        assert_eq!((status, body["received"].as_u64()), (409, Some(3)));
    }
    assert_eq!(pc.put(&id, 3, b"too much").await.0, 400);
    pc.put(&id, 3, b"def").await;
    pc.wait_until_done(&id).await;
    assert_eq!(pc.saved("a.bin"), b"abcdef");
}

#[tokio::test(flavor = "multi_thread")]
async fn handles_empty_and_repeated_files() {
    let pc = Pc::start();
    for name in ["empty.txt", "empty (1).txt"] {
        let id = id_of(&pc.start_upload("empty.txt", 0).await);
        pc.wait_until_done(&id).await;
        assert_eq!(pc.saved(name), b"");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_removes_the_partial_file() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 6).await);
    pc.put(&id, 0, b"abc").await;
    assert_eq!(pc.partials(), 1);
    assert_eq!(
        pc.send(&format!("DELETE /api/uploads/{id}"), b"").await.0,
        204
    );
    assert_eq!(pc.partials(), 0);
    assert_eq!(pc.put(&id, 3, b"def").await.1["state"], "cancelled");
    assert_eq!(pc.start_upload("a.bin", 6).await.1["received"], 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn refuses_files_that_do_not_fit_on_the_disk() {
    let pc = Pc::start();
    let (_, body) = pc.start_upload("huge.bin", 1 << 52).await;
    assert_eq!(body["error"], DISK_FULL);
    assert!(matches!(
        pc.app.transfers.all()[0].status(),
        Status::Failed(_)
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn changing_folder_leaves_current_uploads_where_they_are() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 6).await);
    pc.put(&id, 0, b"abc").await;

    let other = tempfile::tempdir().unwrap();
    pc.app
        .set_store(Store::open(other.path().join("new")).unwrap());
    let again = pc.start_upload("a.bin", 6).await;
    assert_eq!(again.1["received"], 3);
    pc.put(&id, 3, b"def").await;
    pc.wait_until_done(&id).await;
    assert_eq!(pc.saved("a.bin"), b"abcdef");

    let id = id_of(&pc.start_upload("b.bin", 3).await);
    pc.put(&id, 0, b"xyz").await;
    pc.wait_until_done(&id).await;
    let saved = fs::read(other.path().join("new").join("b.bin")).unwrap();
    assert_eq!(saved, b"xyz");
}

#[tokio::test(flavor = "multi_thread")]
async fn receives_nothing_before_a_file_is_accepted() {
    let pc = Pc::start();
    let id = id_of(&pc.offer("a.bin", 3).await);
    assert_eq!(pc.put(&id, 0, b"abc").await.1["state"], "waiting");
    assert_eq!(fs::read_dir(pc.folder.path()).unwrap().count(), 0);

    pc.app.decline(&pc.app.transfers.find(&id, "d").unwrap());
    assert_eq!(pc.put(&id, 0, b"abc").await.1["state"], "declined");
    assert_eq!(fs::read_dir(pc.folder.path()).unwrap().count(), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn trusted_phones_still_get_asked_about_programs() {
    let pc = Pc::start();
    assert_eq!(pc.offer("a.jpg", 3).await.1["state"], "waiting");
    pc.app.trust("d");
    assert_eq!(pc.offer("b.jpg", 3).await.1["state"], "accepted");
    assert_eq!(pc.offer("b.jpg.exe", 3).await.1["state"], "waiting");
}

#[tokio::test(flavor = "multi_thread")]
async fn phones_cannot_touch_each_others_files() {
    let pc = Pc::start();
    let id = id_of(&pc.start_upload("a.bin", 6).await);
    assert!(pc.app.transfers.find(&id, "other").is_none());
    assert_eq!(pc.send("GET /api/uploads", b"").await.1[0]["id"], *id);
}
