# file transfer

send files from your phone to your pc over your own network. open the app, scan the qr code, pick your files. there's nothing to install on the phone, and nothing goes through the internet unless you turn that on.

## [download for windows](https://github.com/kerwinmok/file-transfer/releases/latest/download/file-transfer.exe)

1. download `file-transfer.exe` and double click it. it runs on its own, so you can keep it anywhere.
2. windows might say it "protected your pc", because the exe isn't signed with a paid certificate. press **more info**, then **run anyway**.
3. when windows asks about network access, allow it for the kind of network you're on (public or private). without that, your phone can't connect.
4. scan the code with your phone's camera, choose files, and accept them on the pc.

files are saved in `Downloads\File Transfer`, or any folder you pick with the change folder button.

## how it works

**connecting.** the app runs a small web server on your pc. the qr code is a link to it, made of your pc's address on your network and a random key. scanning it opens the upload page in your phone's browser. your router passes the files straight from the phone to the pc, so there's no upload to a website, no data use, and no size limit besides the free space on your pc.

**asking first.** when you choose files, the phone only sends their names and sizes. nothing is received until you press accept on the pc.

**sending in pieces.** the phone cuts each file into pieces of 16 mb and sends them one after another. the pc writes them to disk as they come in, so even a 50 gb file doesn't fill up its memory. an unfinished file waits in a `.partial` folder and only gets its real name once all of it is there, so you never end up with half a video that looks complete.

**picking up where it left off.** the pc doesn't throw away a piece that was cut off halfway. it keeps every byte that arrived. so if the wifi drops 10 mb into a piece:

1. the phone notices, waits a moment and asks the pc "how much of this file do you have?"
2. the pc looks at the size of the unfinished file and answers with the exact number of bytes
3. the phone continues from that byte

nothing that already arrived is sent again. it also works after closing the page or restarting the app: scan the new code and choose the same file again. the pc recognises it by its name, size, date and which phone it came from. unfinished files are kept for 7 days, and the save folder has to be the same as before.

**finishing.** once all of it is there, windows checks the file for viruses, and then it moves to your folder. if a file with that name already exists, the new one becomes `name (1)`. nothing gets replaced.

## with a cable

plug your iphone in and choose **with a cable** at the top. instead of windows' jumble of folders, you get all your photos and videos in one place, sorted by day with the newest first.

- click photos to select them. hold shift to select everything in between, or tick a day to get all of it
- show only photos, videos or screenshots, and hide the ones you've saved before
- they're saved in the same folder as files sent over wifi. if you like, with a folder for each month
- a live photo is one tile, and it's saved as a picture and a short video
- the app only reads from the phone. nothing on it is changed or deleted

unlock the phone and tap **trust** or **allow** when it asks. a cable only gives access to photos and videos, not to albums or the files app. photos that are only in icloud don't show up.

if some photos won't save, go to settings, apps, photos on the iphone and set **transfer to mac or pc** to **keep originals**.

## staying safe

- the key changes every time the app starts, and requests without it are refused.
- you accept each file yourself. **always accept from this phone** skips the question until you close the app, but never for programs.
- files that can run something, such as `.exe` or `.bat`, get a warning, even when they're disguised as `photo.jpg.exe`.
- your antivirus gets to look at every file before it's saved. files are also marked as downloaded from the internet, so windows is careful when you open them. no antivirus catches everything, so still don't open things you don't recognise.
- the app only saves files. it never opens or runs them.
- on your own network files are sent over plain http, so someone else on that network could read them in transit. don't use it on public wifi.

## send from anywhere

normally the phone has to be on the same network as the pc. with this switch on, the app gets a temporary https link from cloudflare's free tunnel program, `cloudflared`, and the qr code uses that instead. the app offers to install it the first time.

- the link has its own key, and only the first phone that uses it gets in
- pieces are 8 mb here, and cloudflare only passes on complete ones. if the connection drops, the piece that was cut off is sent again
- it turns off after 10 minutes without uploads, when you flip the switch, or when you close the app
- files pass through cloudflare, which could technically see them. they also use your phone's data and depend on your internet speed
- someone still has to accept the files on the pc, unless you chose always accept for that phone
- some networks block the tunnel. the app tells you if that happens

## if your phone can't open the page

- make sure the phone is on wifi and not mobile data, and on the same network as the pc. the pc can be on a cable.
- pick another address from the list under the qr code.
- if you said no to windows the first time, search for "allow an app through windows firewall" in the start menu and tick `file-transfer`.
- guest, school and work networks often stop devices from talking to each other. use a home network or your phone's hotspot instead.

## good to know

- keep the page open and the screen on while sending. phones pause uploads in the background, and they continue when you come back to the page.
- changing the folder doesn't move a file that's already on its way, only the ones you accept after it.
- usb sticks formatted as fat32 can't hold files over 4 gb.

## build it yourself

you need [rust](https://rustup.rs).

```powershell
cargo run --release
```

```powershell
cargo test
```

to try the cable page without a phone, set `FILE_TRANSFER_PHONE` to a folder with pictures and use `cargo run`.

to publish a release, raise the version in `Cargo.toml`, then open [the release page under actions](https://github.com/kerwinmok/file-transfer/actions/workflows/release.yml) and press **run workflow**. github runs the tests, builds the exe and publishes it. pushing a tag such as `v1.0.2` does the same.
