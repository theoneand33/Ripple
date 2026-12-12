# Ripple recurrence models

Run from the repository root with Cargo and Bun. The host uses Ripple's Rust
modules and the same Rune clock implementation as the app. Its only input
between actions is the task line or calendar file. Each model runs sequentially.

```sh
tests/tear/run.sh --runs 100 --seed 42
```

The following commands replay each original regression twice. All should pass.

## Monthly tasks

The `month-end` check expects two on-time completions of a January 31 task
to give February 28 and March 31.

```sh
tests/tear/run.sh --test monthly --replay tpbt1_VFBCVAEBKF0RD4F5daICAAACAAAAAAAAAgAAAAAzNEfA --twice
```

## Feed cutoff

Extend a trip to two days and add a January 10 start with RDATE. The calendar
should still show it when imported with a January 11 cutoff. The
`keep-overlap` check compares the feed with the days covered by the event.

```sh
tests/tear/run.sh --test feed --replay tpbt1_VFBCVAEBKF0RD4F5daICAAADAAAAAAABAwAAAADVZJdF --twice
```

## Series exceptions

Move the January 1 occurrence to January 2, then cancel the original January 2
occurrence. The `same-days` check expects the feed and CalDAV to both show the
moved occurrence on January 2.

```sh
tests/tear/run.sh --test series --replay tpbt1_VFBCVAEBKF0RD4F5daICAAACAAAAAAABAgAAAADcBCzZ --twice
```
