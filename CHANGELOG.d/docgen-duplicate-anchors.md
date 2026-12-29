section: Fixed
* Accept GitHub duplicate-heading anchors in `srx-docgen check`. GitHub gives a repeated heading the anchors `#overview`, `#overview-1`, `#overview-2`, but the anchor check stored each slug only once, so a valid link to `#overview-1` failed as a broken anchor.
