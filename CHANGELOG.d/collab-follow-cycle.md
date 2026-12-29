section: Fixed
* Close a follow-mode cycle gap in `srx-collab`. `FollowModeState::set_peer_follow` walked only remote follow edges, so it accepted a peer edge that closes a cycle through the local node (A follows B, B follows C, then C follows A). It now also walks the local `following` edge, matching the check in `start_following`.
