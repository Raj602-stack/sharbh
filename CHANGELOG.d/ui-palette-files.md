section: Fixed
* Show up to 18 matching files in the `srx-ui` command palette for plain queries. The file loop compared the cap against the whole result list, which already held the matching commands, so a query such as `editor` that matches many commands showed only one file.
