//go:build !unix

package biatec

import "os"

// Windows has no owners in this sense.
func ownedByUser(os.FileInfo) bool { return true }
