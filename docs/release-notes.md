# Release notes

## Unreleased

If a version change on the same server core publishes a new runtime but
cannot save `server.json`, it now reports the failure without deleting
the published directory. The retained runtime can use additional disk space.

**Linux and Windows:** Restoring worlds from ZIP is temporarily disabled
to prevent data loss. Previously, a successful restore could delete the
old world tree. During rollback after a partial restore, cleanup could
delete an already published tree with newer changes, even if the original
world was put back. ZIP creation, export, rename, deletion and full-server
restore are unchanged.
