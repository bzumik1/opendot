# The `ol1` protocol of the RAM loader

The RAM loader is an OpenDot U-Boot that runs from RAM and talks to the installer page over a USB serial port. It takes one image, checks it, starts it, and can say which slot the installed bootloader would choose. This document describes the protocol core in `bootloader/u-boot/src/board/opendot/cannoli/opendot_ol1.c` and what the parts around it must do. The core has no hardware in it and is not linked into an image yet: the USB function and the loader image are later parts. [web-flasher.md](web-flasher.md) describes the page and the `od1` protocol of the installer system.

No command writes, erases or reads out the flash, opens a shell, reads or writes memory, or resets the device.

## Lines

```
page    ol1 SESSION ID COMMAND ARGUMENTS CRC
loader  OL1 SESSION ID OK FIELDS CRC
loader  OL1 SESSION ID ERR CODE CRC
```

- A line is printable ASCII (0x20 to 0x7e) and ends with one line feed. Fields are separated by exactly one space. With the line feed a line has at most `line` bytes, a value that `HELLO` reports and that is at least 4096.
- `CRC` is the CRC-32 of zlib over everything before the last space, as 8 lower-case hex digits.
- `SESSION` is 16 lower-case hex digits that the page picks at random for each connection.
- Numbers are decimal without leading zeros. A SHA-256 is 64 lower-case hex digits. Base64 is the standard alphabet with padding, and only the canonical text is accepted.
- A line that is too long, contains any other byte (also `\r`, 0x00 and 0x03) or has a wrong CRC is dropped up to its line feed, without an answer. So is a line with a good CRC that does not begin with `ol1`, a session, an ID and the space after it, because there is nothing to answer to. An ID above 4294967295 is no ID, and a line that ends after the ID has no space there. With the space and nothing behind it the command is empty, which gets an answer.
- Nothing is echoed, and no byte leaves the protocol. The page first sends 0x00 and a line feed, which ends any unfinished line.

## Sessions and repeated requests

`HELLO` always has the ID 1, takes no arguments and opens the session it names. Its request is always 38 bytes long. Each following request has the next ID.

The page has one request open at a time: it sends the next one only after the answer to the last. The loader keeps one answer, so a page that sent ahead could not get a lost one again. When no answer comes, the page sends the same line again. Both answers may then arrive, so the page ignores every answer whose ID or session is not that of the open request.

The loader keeps the last request and its answer. The same line again gets the same answer and is not carried out twice. This also holds for errors. Another line with the same ID, an older ID or a jump gets `ERR ID`. A command of any other session gets `ERR SESSION`. These two refusals change nothing, and they do not replace the stored answer. Neither does `ERR ARGS` for a `HELLO` with arguments, which opens no session.

A new session drops the stored answer and an unfinished image. It keeps a checked image, the state `failed` or `booting`, `boot`, `nand` and the result of `DRYRUN`. The core is never told that a cable was pulled, and does not need to know: a new `HELLO` always works. A `HELLO` line repeated after a later request gets `ERR ID`. The page opens one session for each connection and does not send `HELLO` again after a later request.

The loader does not remember earlier sessions. A `HELLO` line of an older session that arrives late, for example from a queue on the way, therefore opens that session again and drops an unfinished image like any other. The page then gets `ERR SESSION` for its next request. It does not open a new session: it treats the answer as a lost connection, and the installation stops. `BOOT` is the one exception. After it the page waits for the installer system, as after a `BOOT` without an answer, and stops only if that does not appear. A checked image stays, and even a late `BOOT` of the older session could start only that one, because it names the hash.

The largest ID is 4294967295. After it every new request of the session gets `ERR ID`. The page does not open a new session for that either: to it, `ERR ID` is a refused step, and the installation stops. One connection needs far fewer requests than that. A larger number is not an ID, so such a line is dropped without an answer.

## Commands

| Command | Answer | Errors, in the order of the checks |
| --- | --- | --- |
| `HELLO` | `boot=` `product=cannoli` `build=` `el=3` `max=` `line=` `state=` `nand=` `dryrun=` | `ID`, `ARGS` |
| `LOAD SIZE SHA256` | `OK 0` | `ARGS`, `POWER`, `STATE`, `SIZE` |
| `DATA OFFSET BASE64` | `OK NEXT` | `ARGS`, `STATE`, `OFFSET NEXT`, `DATA`, `SIZE` |
| `CHECK` | `OK SHA256` | `ARGS`, `STATE`, `HASH` |
| `BOOT SHA256` | `OK`, then the port goes away | `ARGS`, `POWER`, `STATE`, `HASH`, `BOOT` |
| `DRYRUN` | `OK` and the fields of `opendot-ab` | `ARGS`, `STATE`, `POWER` |

An unknown or empty command gets `ERR COMMAND`.

- `boot` is 32 hex digits: the first half of a SHA-256 over the processor counter at the first bus reset and at the first configuration, and the count of starts. It differs from start to start, so the page can tell a restart from a reconnection. It is not a secret.
- `state` is `empty`, `loading`, `ready:SHA256`, `booting` or `failed`.
- `nand` is `untouched`, `busy` or `read`. It leaves `untouched` before the first access to the flash, also when that access fails, and never returns to it. Requests are carried out one after another, so the page does not normally see `busy`.
- `dryrun` is `-` before `DRYRUN`, `failed` when it ran without a result, and otherwise its fields joined by commas.
- `LOAD` starts at offset zero. A size of zero, above `max` or too large for any number gives `ERR SIZE`. A refused `LOAD` leaves the previous image as it was.
- `DATA` is accepted only at the next free offset. The decoded length is checked before a byte is copied: an empty `DATA`, one that goes past the size of `LOAD` and any `DATA` after the last byte give `ERR SIZE`. Without the space before the empty text there is one argument too few, which is `ERR ARGS`.
- `CHECK` hashes the image in RAM. Before the last byte has arrived it gives `ERR STATE`, and loading goes on. A difference gives `ERR HASH` and the state `failed`, and only `LOAD` leads on. In the state `ready` it hashes again.
- `BOOT` needs `ready`, the same hash and an untouched flash. If the platform finds that the image cannot be started, the answer is `ERR BOOT` and the state is `failed`.
- `DRYRUN` runs once. A later one gets the stored result, or `ERR POWER` if there is none. From then on `LOAD` and `BOOT` are `ERR POWER` until the power is cut, because the search for the flash has changed its registers.

## What the core expects from its platform

`od_ol1_init()` takes a `struct od_ol1_setup` and returns `false` for an exception level other than 3, an image buffer below 16 MiB, a line buffer below 4096 bytes, or a build name that is empty, longer than 64 characters or not printable without spaces. The caller then must not open the port. Those are the reasons in the setup itself; the sizes come from the caller:

- `lines` is one buffer for two lines, the one that arrives and the last request, which is kept for its repetition. `lines_size` is its whole size in bytes and must be at least twice `line`; `od_ol1_init()` returns `false` for a smaller one.
- `image` has at least `max` bytes.
- `ops`, `ctx`, `build`, `image` and `lines` must stay valid as long as the core is used. The core copies `struct od_ol1_setup` but not what it points to.

`od_ol1_init()` is called once, at the first configuration of the USB device, when both counter values are known. A later bus reset or configuration does not call it again.

`od_ol1_input()` takes received bytes in pieces of any size and runs complete requests before it returns. `od_ol1_boot_size()` is zero until `BOOT` was accepted, and then the size of the image to start.

The caller provides four functions:

| Function | Duty |
| --- | --- |
| `sha256` | Hash a buffer, and feed the watchdog while it does: an image has up to 16 MiB. |
| `send` | Take one complete answer, line feed included, of at most 512 bytes. It copies the text, because the core may reuse its buffer at once, and it may be called again before the previous answer has left. |
| `bootable` | Say whether the image in RAM can be started. It gets the size of `LOAD` and must refuse an image that does not end within it. It has no side effects. |
| `dryrun` | Run the dry run once and write its fields as printable text without commas, shorter than 64 characters with the final zero. `false` means no result. |

None of them may call `od_ol1_input()`.

After `od_ol1_boot_size()` returns a size, the caller waits a bounded time for the answer to leave, while it still passes input on, so that a repeated `BOOT` line gets its stored `OK`. Then it closes the port and starts the image of this size. If the start returns, it resets the device.

## Only the checked bytes start

`CHECK` hashes the bytes of the image and nothing behind them. `LOAD` does not clear the buffer, so the bytes of an earlier, longer image stay there. An image whose header claims more than was sent would then run into bytes that nobody checked. This is why the size goes with the image all the way to the start.

On the board, `od_ram_bootable()` and `od_ram_start()` in `cannoli.c` are the check and the start. Both use `od_ram_image_fit()` in `opendot_ram_image.c`, which accepts a FIT, or an Android boot image with a FIT as its kernel, and requires that

- the kernel of a boot image ends within the size, else the header is not used;
- the FIT has the header version 17, and its total size and its strings block end within the size;
- the strings block holds neither `data-offset` nor `data-position`. With these properties a FIT keeps its data behind its total size. The FIT files of OpenDot do not use them.

`od_ram_start()` repeats the check just before `bootm`. Only the kernel of a boot image is used, so its header may describe other parts, and nothing reads them. The images with fastboot keep their old path, `opendot_fit_addr` over the whole buffer, byte for byte.

The receive path must not lose bytes silently. A lost byte only costs a repeated request, since the CRC drops the line, but a queue that overwrites old data under load makes every line fail.

## Tests

`bootloader/u-boot/tests/test_opendot_ol1.c` runs on the host with the address and undefined behaviour sanitizers, as part of `tools/build-bootloader.sh`. Its image and line buffers are separate heap blocks of the exact size, so a write past either ends the test. It has its own CRC-32 and SHA-256, checked against published values. The last part feeds 100,000 random inputs, mostly valid requests that are damaged, cut or out of order, and checks the state after each.

The main property is that nothing starts that was not received and checked. After every random input the test computes it for itself: in `ready` and `booting` all bytes have arrived, and their SHA-256 is the one of `LOAD`. Fixed tests cover what random input seldom reaches: a hash that differs in any one of its 64 digits, a wrong last byte and one byte too many for sizes around the block and line limits, an image of the full 16 MiB, `LOAD` and `CHECK` in `ready`, and refusals that must leave the image, the session and the stored answer alone. One makes the build name too long after the setup, and every answer must end after exactly 512 bytes.

One test uses the real `od_ram_image_fit()`: a long image, then a short one whose header claims the bytes that the long one left. `CHECK` accepts the short image, because its hash is right, and `BOOT` gives `ERR BOOT`. `test_opendot_ram_image.c` checks the function alone, in heap blocks of the exact size, with every length from nothing to the full image and every limit of the header one byte to each side.
