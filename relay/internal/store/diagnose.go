package store

import (
	"errors"
	"fmt"
	"io/fs"
	"syscall"
)

// Diagnose describes a storage failure for a log: codes only, never the text
// of the error, which can quote SQL parameters or paths.
func Diagnose(err error) string {
	code := 0
	var coded interface{ Code() int }
	if errors.As(err, &coded) {
		code = coded.Code()
	}
	out := fmt.Sprintf("sqlite_code=%d", code)
	var path *fs.PathError
	var number syscall.Errno
	switch {
	case errors.Is(err, syscall.ENOSPC), errors.Is(err, syscall.EDQUOT):
		return out + " file=no-space"
	case errors.Is(err, fs.ErrPermission):
		return out + " file=permission"
	case errors.As(err, &path), errors.As(err, &number):
		return out + " file=other"
	}
	return out
}
