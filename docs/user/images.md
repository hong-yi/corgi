# View images

`view-image` shows an image over the window, drawn as coloured characters. It's a preview made of blocks, in every terminal, Ghostty too: good for telling which screenshot is which, not for reading small text in one.

## Install what draws them

corgi needs [chafa](https://hpjansson.org/chafa/) or [viu](https://github.com/atanunq/viu) on your `PATH`:

```sh
brew install chafa      # macOS; elsewhere, use your package manager
```

chafa 1.14 (Ubuntu 24.04 has it) and viu 1.7 are the oldest that corgi is tested with. Older ones may work; if they don't know the options corgi uses, the preview says so.

It looks for them when you open the first preview, chafa first, and keeps the one that worked. Either will do. With both installed, an image that the first can't draw goes to the other, and the next image starts with chafa again. If neither can draw it, the preview says why the first couldn't. Without either, it says what to install; you don't need to restart corgi after. Only absolute folders in `PATH` are searched.

They run on the machine corgi runs on, also for an image that's on another.

## Open one

| To see | Do this |
|---|---|
| A file | `C-b :`, then `view-image shot.png` |
| The clipboard's image | `C-b :`, then `view-image` |
| Either, from the menu | `C-b m`, then `v`, and type or drop a path. Enter with nothing typed shows the clipboard's. |
| Another one | Drop an image file on the open preview |

`Esc` or `q` closes it. Other keys do nothing, and never reach the pane behind.

A path starts from the focused pane's folder, and `~/` is your home. A name with spaces needs no quotes. One that starts with a dash goes after `--`: `view-image -- -x.png`.

There is no default key. To have one:

```toml
[[keys.bind]]
key = "V"
command = "view-image -p"
```

The bottom line says the image's kind, its size in pixels and which program drew it. Make the window bigger, or its font smaller, and the image is drawn again with more detail.

Only these open a preview. A path or an image that a program prints never does.

## Images on another machine

In a pane on [another machine](remote-machines.md), the path is one on that machine. corgi fetches the file through core and draws it here, and the title starts with the machine's name. It never looks for that path on this machine, also when the other can't be reached.

The clipboard and dropped files are always this machine's.

## Limits

- PNG, JPEG, GIF (its first frame) and WebP, recognised by their content.
- Files of up to 32 MB here; 8 MB from the clipboard or another machine.
- 10,000 pixels a side, and 50 million in all.
- 3 seconds for a program to draw it. One that takes longer, or prints too much, is stopped, and the other isn't tried.

## Programs that print images

corgi's panes show characters, so an image that a program prints with the kitty, iTerm2 or sixel protocols isn't shown. corgi doesn't claim it can: a program that asks draws some other way.

`chafa` doesn't ask when corgi runs in Ghostty. It goes by the variables Ghostty sets, prints a kitty image, and nothing shows. Ask it for characters:

```sh
chafa -f symbols photo.png
```

## Related

- [commands.md](commands.md#view-image): the command
- [remote-machines.md](remote-machines.md#pasting-images-into-remote-panes): giving a program in a pane an image
