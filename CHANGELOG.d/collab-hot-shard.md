section: Fixed
* Keep `MAX_HOT_PROSE_SHARDS` hot plan shards after a rewrite in `srx-collab`. `PlanShardIndex::write_signed_shard` counted the old copy of a resident hot shard during LRU eviction, so a rewrite evicted another shard and left 7 of 8 hot slots in use.
