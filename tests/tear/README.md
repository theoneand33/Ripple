# Ripple recurrence models

Run from the repository root with Cargo and Bun. The host uses Ripple's Rust
modules and the same Rune clock implementation as the app. Its only input
between actions is the task line or calendar file. Each model runs sequentially.

```sh
tests/tear/run.sh --runs 100 --seed 42
```

These searches currently fail. The following commands replay each failure twice.

## Monthly tasks

Completing a January 31 task on time twice gives February 28 and March 28.
The `month-end` check expects March 31. Each completion saves only the new
due day, losing the original day after February.

```sh
tests/tear/run.sh --test monthly --replay tpbt1_VFBCVAEBKF0RD4F5daICAAACAAAAAAAAAgAAAAAzNEfA --twice
```

## Feed cutoff

Extend a trip to two days and add a January 10 start with RDATE. The calendar
shows it on January 11, but importing with that cutoff drops it. The
`keep-overlap` check compares the feed with the days covered by the event.

```sh
tests/tear/run.sh --test feed --replay tpbt1_VFBCVAEBKF0RD4F5daICAAADAAAAAAABAwAAAADVZJdF --twice
```

## Series exceptions

Move the January 1 occurrence to January 2, then cancel the original January 2
occurrence. The `same-days` check finds that the feed shows January 2 while
CalDAV loses both occurrences. The skipped date filters out the moved start.

```sh
tests/tear/run.sh --test series --replay tpbt1_VFBCVAEBKF0RD4F5daICAAACAAAAAAABAgAAAADcBCzZ --twice
```
