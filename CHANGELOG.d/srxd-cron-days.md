section: Fixed
* Match standard cron day semantics in the `srxd` local automation scheduler. When both day-of-month and day-of-week are restricted, `is_schedule_due` required both to match, so `0 9 1 * 1` ran only on a 1st that is a Monday. It now runs when either field matches, as in Vixie cron and POSIX `crontab`.
