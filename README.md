# file transfer

send files from your phone to your pc over your own network. open the app, scan the qr code, pick your files. there's nothing to install on the phone, and nothing goes through the internet.

- any kind of file, with no size limit besides the free space on your pc
- picks up where it left off if the wifi drops, the phone locks or the app gets closed
- never replaces a file that's already there
- files are saved in `Downloads\File Transfer`, or any folder you pick with the change folder button

## run it

you need [rust](https://rustup.rs). then:

```powershell
cargo run --release
```

this also makes `target\release\file-transfer.exe`, which runs on its own. you can move it wherever you like.

the first time you open it, windows asks about network access. allow it for the kind of network you're on (public or private), or your phone won't be able to connect.

## if your phone can't open the page

- make sure the phone is on wifi and not mobile data, and on the same network as the pc. the pc can be on a cable.
- pick another address from the list under the qr code.
- if you said no to windows the first time, search for "allow an app through windows firewall" in the start menu and tick `file-transfer`.
- guest, school and work networks often stop devices from talking to each other. use a home network or your phone's hotspot instead.

## good to know

- keep the page open and the screen on while sending. phones pause uploads in the background. if that happens, open the page again and it carries on.
- if the page or the app was closed, scan the new code and choose the same file again to continue. unfinished files are kept for 7 days. this only works if the save folder is still the same.
- changing the folder doesn't move a file that's already on its way, only the ones after it.
- usb sticks formatted as fat32 can't hold files over 4 gb.
- the qr code has a random key that changes every time the app starts, and uploads without it are refused.
- files are sent over plain http, so someone else on the same network could read them in transit. don't use it on public wifi.

## tests

```powershell
cargo test
```
