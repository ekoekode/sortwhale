# Plan: one search, filter and sort for Files and Tools

Status 2026-12-10: all three stages built, not committed. Not done: sort by space to save, copies,
score or unused; filtered speed not measured on a large archive; Compare keeps its old bar.

## Today
- `web/filters.js` has the full set (name, type, year, size, codec, bit depth, resolution, bit
  rate, modified and created dates), used by the older pages.
- Files sorts only by its column headers (`homeSort`, in the browser). Tools use `narrowBar`
  (search and a short sort list) and Media has its own selects (`mediaWant`).
- The server already filters with `Filter` in `src/find.rs`.

## One bar, everywhere
```
[ Search name, folder or project        ]  [ Sort & filter ]  [ Clear ]
```
- The same component on Files (each side) and every tool.
- **Sort & filter** is highlighted whenever any sort or filter is on, with the count.
- **Clear** resets search, sort and every filter on that bar. It shows only when something is on.
- Column headers still sort, and set the same state as the window.

## The window
Floating, draggable by its title, closed by its X or Escape. The list stays usable behind it and
updates as you change things. Its position is remembered and kept on screen. On a narrow screen
it is a sheet from the bottom.

| Section | Options |
|---|---|
| Sort (up to two, each up or down) | Name, folder, size, file count, modified, created, bit rate, space to save, copies, score, unused |
| What | Type, size range, year, modified and created date ranges |
| Media (once details are read) | Codec, bit depth, resolution, bit rate range |
| This tool | Duplicates: copies. Clean up: reason, score. Organize: destination. Media: show, older than |
| Show | Decided items |

An option that does not apply to a page is left out rather than greyed.

## Behaviour
- Files and each tool keep their own settings; switching tools does not carry filters across.
- The two Files sides are independent. The window's title says which side it is for.
- **Bulk actions cover only what the filter matches**, across every page of results, and the
  button says so with a number: "Remove 214 matching".
- Folders show if anything inside matches; the chart and the split bars count matches only.

## Cost
Sorting and filtering happen on the server, which also pages the results: the browser never holds
the whole list. Filtered folder totals cannot come from the saved totals, so measure filtering
at the top of a large archive and show a working line if it takes over a second.

## Stages
1. The shared bar and window, over the options each page already has. Highlight and Clear.
2. Files filtered on the server, with filtered charts.
3. Tools take the full `Filter`; bulk actions honour it, with tests that nothing outside the
   filter changes.
