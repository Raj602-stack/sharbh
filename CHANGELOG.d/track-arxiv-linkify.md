section: Fixed
* Link two more bare arXiv ID forms in `srx-track`. `linkify_bare_arxiv` skipped an ID followed by a sentence-ending period (`Based on 2409.14252.`), which `srx-docgen check` then flags as `BARE_ARXIV_ID`. It also skipped a 4-digit `YYMM.NNNN` ID at the very end of the text because its length guard required one extra byte.
