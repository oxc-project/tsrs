// Helpers shared by the Go oracles that read files and file lists (ast, binder, nilfields, printer).
// tools/oracle/build.mjs adds this file to the package of every oracle that lists it.
package main

import (
	"strings"

	"github.com/microsoft/TypeScript/tsc/internal/ast"
	"github.com/microsoft/TypeScript/tsc/internal/tspath"
)

func rfp(p string) tspath.RootedFilePath {
	return tspath.RootedFilePath(tspath.RootedPathFromAbsolute(p))
}

// parseFlags reads the FLAGS column of a file list: "j" for JSX, "f" for Force, "-" or empty for neither.
func parseFlags(flags string) ast.ExternalModuleIndicatorOptions {
	return ast.ExternalModuleIndicatorOptions{JSX: strings.Contains(flags, "j"), Force: strings.Contains(flags, "f")}
}

// splitLine splits a "path[\tFLAGS]" list line, defaulting FLAGS to "-".
func splitLine(line string) (string, string) {
	path, flags, _ := strings.Cut(line, "\t")
	if flags == "" {
		flags = "-"
	}
	return path, flags
}
