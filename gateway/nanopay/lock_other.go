//go:build !(linux || darwin || freebsd || netbsd || openbsd || dragonfly)

package nanopay

import (
	"errors"
	"os"
)

// lockFile fails on platforms without flock, Windows included. Without a lock
// two gateways sharing one claims file could both accept the same block, and on
// Windows the claims file's directory entry cannot be fsynced, so the file
// claim store refuses to open there (fail closed) until that is validated.
func lockFile(*os.File) error {
	return errors.New("file locking is not supported on this platform")
}

// syncDir fsyncs a directory so a newly created entry in it is durable.
func syncDir(dir string) error {
	d, err := os.Open(dir)
	if err != nil {
		return err
	}
	defer d.Close()
	return d.Sync()
}
