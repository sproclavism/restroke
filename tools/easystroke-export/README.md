# easystroke-export

Exports an [easystroke](https://github.com/thjaeger/easystroke) gesture
database as JSON for `restroke import-easystroke`.

easystroke saves its gestures (`~/.easystroke/actions-*`) and preferences
(`~/.easystroke/preferences-*`) as boost::serialization archives. Their exact
layout depends on boost's object tracking, so this tool reads them with boost
itself, using classes that serialise exactly like easystroke's. That keeps the
import faithful, at the cost of a small C++ build step.

## Build

Needs a C++17 compiler and boost (headers + `libboost_serialization`):

```sh
sudo pacman -S boost          # Arch; Debian/Ubuntu: sudo apt install libboost-serialization-dev
make
```

Without installing the headers system-wide, unpack them anywhere (e.g. from
your distribution's boost package or a boost release of the same version as
your `libboost_serialization`) and run `make BOOST_INCLUDE=/path/to/include`.

## Use

```sh
./easystroke-export ~/.easystroke/actions-0.5.6 ~/.easystroke/preferences-0.5.5 > easystroke.json
restroke import-easystroke easystroke.json --dry-run    # see what would be added
restroke import-easystroke easystroke.json              # add it (after a backup)
```

The preferences file is optional; it provides easystroke's per-application
exceptions (gestures disabled, or a different gesture button).
