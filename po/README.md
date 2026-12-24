# Translations

Commander's texts are written in English in the code. Each other language is one
file in this folder, such as `de.po`, in the usual gettext format, so Poedit,
Gtranslator, Weblate, and plain text editors can all edit it. The build puts the
translations into the program. Nothing extra has to be installed or packaged.

| File | Content |
| --- | --- |
| `commander.pot` | Every text of the program, written by `cargo xtask i18n` |
| `de.po` | German |

## Improve a translation

Edit the `msgstr` lines of the language's file, then run:

```console
cargo xtask i18n
```

It reports how many texts are still untranslated, and stops with a list of
mistakes, such as a missing `{name}` or a missing plural form. An untranslated
text appears in English. Start Commander with `./dev.sh` to see the result.

## Add a language

1. Copy `commander.pot` to `<code>.po`. The code is that of the desktop language,
   such as `fr`, or `pt_BR` when the country matters.
2. Fill in the header. `X-Language-Name` is what the speakers call their language.
   It is shown in Settings. `Plural-Forms` is listed for each language in the
   [gettext manual](https://www.gnu.org/software/gettext/manual/html_node/Plural-forms.html).

   ```po
   "Language: fr\n"
   "X-Language-Name: Français\n"
   "Plural-Forms: nplurals=2; plural=(n > 1);\n"
   ```

3. Translate the texts and run `cargo xtask i18n`.

The language then appears in Settings → Appearance, and Commander uses it on
desktops that are set to it. A translation may be incomplete.

Commander draws its interface from left to right. Right-to-left languages have not
been tested.

## What to look out for

- `{name}` stands for a value. Keep it unchanged, and move it to where it belongs in
  the sentence.
- `msgctxt` explains where a short word appears, such as “Short month name” or “Key
  on the keyboard”.
- `Words that every message about a failure contains` is a list separated by `|`.
  Commander uses it to tell an error message from its explanation, and to show the
  two in separate lines. Every translation of “Could not …” and “Cannot …” has to
  contain one of these words. In German they are „konnte nicht“, „kann nicht“, and so on.
- The punctuation, quotation marks, and spacing are part of the text. Use those of
  your language.
- `{day} {month} {year}` and similar texts set the order of a date.

## In the code

```rust
tr("Copy")                                    // a fixed text
tr!("Renamed to {name}", name)                // with a value
tr_n!(count, "{count} item", "{count} items") // depends on a number
tr_c("Color tag", "Red")                      // a word that needs an explanation
mark("Copy")                                  // a constant; pass it to tr() when shown
```

Translate whole sentences. Do not join translated pieces, because the order of words
differs between languages. Run `cargo xtask i18n` after adding or changing a text, and
translate it in `de.po`. `cargo test` fails while the template is out of date, while a
translation contains mistakes, or while German is incomplete.

The window test `gtk_german_texts_fit_the_window_and_dialogs` opens the window, menus,
and dialogs in German. It fails when a label is cut off or appears in English although
a translation exists.
