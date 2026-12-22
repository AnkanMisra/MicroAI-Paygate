//go:build !(linux || darwin || freebsd || netbsd || openbsd || dragonfly || windows)

package nanopay

import (
	"errors"
	"os"
)

// lockFile fails on platforms without flock or LockFileEx. Without a lock two
// gateways sharing one claims file could both accept the same block, so the
// file claim store refuses to open there (fail closed).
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
