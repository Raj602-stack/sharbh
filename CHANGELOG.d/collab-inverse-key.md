section: Fixed
* Make `srx-collab` CRDT replicas converge when an inverse op names a different key than its target. `DocState::apply_op` recomputed the latest value only under the inverse op key, so a replica that received the target first kept showing the removed value while a replica that received the inverse first did not.
