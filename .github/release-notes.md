**[download file-transfer.exe](https://github.com/kerwinmok/file-transfer/releases/latest/download/file-transfer.exe)**, double click it, and scan the qr code with your phone. there's nothing to install on the pc or the phone.

windows might say it "protected your pc", because the exe isn't signed with a paid certificate. press **more info**, then **run anyway**. it also asks about network access the first time. allow it, or your phone can't connect.

## what it does

- sends any kind of file from your phone to your pc over your own network, with no size limit besides your free space
- shows the photos on an iphone that's plugged in, sorted by day, so you can pick the ones you want
- asks you on the pc before it accepts anything, with an extra warning for programs
- has windows check every file for viruses before it's saved
- continues where it stopped if the connection drops (explained below)
- lets you pick the folder files are saved in
- has a **send from anywhere** switch for phones on another network, which uses cloudflare's free tunnel program

## how it picks up where it left off

yes, files are sent in chunks. your phone cuts each file into 16 mb pieces and sends them one after another, and the pc adds each one to the end of an unfinished file on its disk.

it doesn't go back to the start of the piece that got cut off, though. the pc keeps every byte that arrived, even from half a piece. say you're sending a 1 gb video and the wifi drops at 410 mb:

1. the pc still has those 410 mb in the unfinished file
2. once it's back, the phone asks "how much of this file do you have?"
3. the pc checks the size of the unfinished file and answers with the exact number of bytes
4. the phone sends the rest from that byte, so 590 mb instead of the whole 1 gb

pieces always go in order, so there are never gaps to fill in. the video only shows up in your folder once all of it is there.

**if the wifi drops or your phone locks,** it continues by itself when you're back on the page.

**if you closed the page or the app,** open the app, scan the new code and choose the same file again. the pc recognises it and continues. unfinished files are kept for 7 days, and the save folder has to be the same as before.

**with send from anywhere,** pieces are 8 mb and cloudflare only passes on complete ones. a piece that was cut off is sent again, so you repeat 8 mb at most.

there's more on how it all works in the [readme](https://github.com/kerwinmok/file-transfer#how-it-works).
