# SortWhale bugs

Fixed 2026-12-09 (rebuilt, not yet confirmed on the NAS)

1. **Counters restart after Pause → Resume.** Folder and item counts and the clock now carry on from
   what the interrupted scan had already read.
2. **Refreshing the page during a scan shows nothing.** The sidebar now shows Setup, Index and
   Connect Agent while indexing, instead of staying empty.
3. **Closing the right info panel leaves its space empty.** The grid columns are now stated outright
   when a side is closed, so the middle takes the room.
