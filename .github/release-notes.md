**[download file-transfer.exe](https://github.com/kerwinmok/file-transfer/releases/latest/download/file-transfer.exe)**, double click it, and scan the qr code with your phone. there's nothing to install on the pc or the phone.

windows might say it "protected your pc", because the exe isn't signed with a paid certificate. press **more info**, then **run anyway**. it also asks about network access the first time. allow it, or your phone can't connect.

## what it does

- sends any kind of file from your phone to your pc over your own network, with no size limit besides your free space
- asks you on the pc before it accepts anything, with an extra warning for programs
- has windows check every file for viruses before it's saved
- continues where it stopped if the connection drops. the pc keeps every byte that arrived, and the phone asks how much that was and sends the rest
- lets you pick the folder files are saved in
- has a **send from anywhere** switch for phones on another network, which uses cloudflare's free tunnel program

there's more on how it all works in the [readme](https://github.com/kerwinmok/file-transfer#how-it-works).
