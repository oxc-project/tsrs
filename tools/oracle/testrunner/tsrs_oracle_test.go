package testrunner

// tsrs oracle (tools/oracle/testrunner): ground truth for the tsrs test harness.
//
//	names   one JSON line per test file: suite, file, variants (configuredName, skip reason or harness error)
//	diags   one JSON line per test variant: input files, diagnostics (structured), pretty flag, the Go-rendered
//	        error baseline text, and the skip reason or harness error
//
// This file runs as a test inside upstream's internal/testrunner package so it can call the harness's own unexported
// code (getCompilerFileBasedTest, makeUnitsFromTest, newCompilerTest, skippedTests) with a real *testing.T. Run it
// with tools/oracle/testrunner/run.mjs, which adds it to the package with `go test -overlay`, reads the skip and
// failure messages from `go test -json` and fills them into the rows this test writes.
//
// Every variant runs in its own subtest. A variant the harness skips gets "skip". One that fails gets "error",
// except a fatal error from SkipUnsupportedCompilerOptions (amd, outFile), which upstream uses to reject options
// and which is reported as a "fatal: " skip. Until run.mjs fills in the message, a row carries the subtest name
// and the outcome in "pending".

import (
	"bufio"
	"encoding/json"
	"errors"
	"fmt"
	"os"
	"regexp"
	"slices"
	"strconv"
	"strings"
	"sync"
	"testing"

	"github.com/microsoft/TypeScript/tsc/internal/ast"
	"github.com/microsoft/TypeScript/tsc/internal/core"
	"github.com/microsoft/TypeScript/tsc/internal/diagnosticwriter"
	"github.com/microsoft/TypeScript/tsc/internal/locale"
	"github.com/microsoft/TypeScript/tsc/internal/testutil"
	"github.com/microsoft/TypeScript/tsc/internal/testutil/harnessutil"
	"github.com/microsoft/TypeScript/tsc/internal/testutil/tsbaseline"
	"github.com/microsoft/TypeScript/tsc/internal/tspath"
)

type tsrsPending struct {
	Test    string `json:"test"`
	Outcome string `json:"outcome"` // "skip", "fatal" or "error"
}

type tsrsVariant struct {
	Name    string       `json:"name"`
	Skip    string       `json:"skip,omitempty"`
	Error   string       `json:"error,omitempty"`
	Pending *tsrsPending `json:"pending,omitempty"`
}

type tsrsNamesRow struct {
	Suite    string         `json:"suite"`
	File     string         `json:"file"`
	Skipped  bool           `json:"skipped,omitempty"`
	Error    string         `json:"error,omitempty"`
	Pending  *tsrsPending   `json:"pending,omitempty"`
	Variants []*tsrsVariant `json:"variants,omitempty"`
}

type tsrsDiag struct {
	File     string      `json:"file,omitempty"`
	Pos      int         `json:"pos"`
	End      int         `json:"end"`
	Code     int32       `json:"code"`
	Category int         `json:"category"`
	Source   string      `json:"source,omitempty"`
	Message  string      `json:"message"`
	Key      string      `json:"key,omitempty"`
	Args     []string    `json:"args,omitempty"`
	Chain    []*tsrsDiag `json:"chain,omitempty"`
	Related  []*tsrsDiag `json:"related,omitempty"`
}

type tsrsFile struct {
	Name    string `json:"name"`
	Content string `json:"content"`
}

type tsrsDiagsRow struct {
	Suite    string            `json:"suite"`
	Name     string            `json:"name"`
	Skip     string            `json:"skip,omitempty"`
	Error    string            `json:"error,omitempty"`
	Pending  *tsrsPending      `json:"pending,omitempty"`
	Pretty   bool              `json:"pretty,omitempty"`
	Files    []tsrsFile        `json:"files,omitempty"`
	Diags    []*tsrsDiag       `json:"diags,omitempty"`
	Texts    map[string]string `json:"texts,omitempty"`
	Baseline string            `json:"baseline,omitempty"`
}

func tsrsToJSON(d diagnosticwriter.Diagnostic, texts map[string]string) *tsrsDiag {
	j := &tsrsDiag{
		Pos:      d.Pos(),
		End:      d.End(),
		Code:     d.Code(),
		Category: int(d.Category()),
		Source:   d.Source(),
		Message:  d.Localize(locale.Default),
	}
	if ad, ok := d.(*diagnosticwriter.ASTDiagnostic); ok {
		j.Key = string(ad.Diagnostic.MessageKey())
		j.Args = ad.Diagnostic.MessageArgs()
	}
	if f := d.File(); f != nil {
		j.File = f.FileName().AsString()
		if !strings.HasPrefix(j.File, "bundled:///") {
			texts[j.File] = f.Text()
		}
	}
	for _, c := range d.MessageChain() {
		j.Chain = append(j.Chain, tsrsToJSON(c, texts))
	}
	for _, r := range d.RelatedInformation() {
		j.Related = append(j.Related, tsrsToJSON(r, texts))
	}
	return j
}

// tsrsSubtest runs f as subtest name and reports how it ended: nil when it passed, otherwise the subtest's full name
// and outcome. f sets *fatalIsSkip while a fatal error means rejected options rather than a harness failure.
func tsrsSubtest(t *testing.T, name string, f func(t *testing.T, fatalIsSkip *bool)) *tsrsPending {
	var sub *testing.T
	fatalIsSkip := false
	t.Run(name, func(t *testing.T) {
		sub = t
		defer func() {
			// Matches the old oracle's message for a panic, without upstream's stack trace, which would make the
			// output differ from run to run.
			if r := recover(); r != nil {
				t.Fatalf("panic: %v", r)
			}
		}()
		f(t, &fatalIsSkip)
	})
	switch {
	case sub.Skipped():
		return &tsrsPending{Test: sub.Name(), Outcome: "skip"}
	case sub.Failed() && fatalIsSkip:
		return &tsrsPending{Test: sub.Name(), Outcome: "fatal"}
	case sub.Failed():
		return &tsrsPending{Test: sub.Name(), Outcome: "error"}
	}
	return nil
}

// tsrsRunVariant mirrors CompilerBaselineRunner.runSingleConfigTest up to the point where it starts comparing baselines.
// fill runs before the unsupported-options check so that skipped variants still report their inputs.
func tsrsRunVariant(t *testing.T, fatalIsSkip *bool, test *compilerFileBasedTest, testName string, config *harnessutil.NamedTestConfiguration, fill func(*compilerTest)) {
	if !testutil.TestProgramIsSingleThreaded() {
		if msg, ok := concurrentSkippedTests[tspath.GetBaseFileName(test.filename)]; ok {
			t.Skipf("Skipping in concurrent mode: %s", msg)
		}
	}
	payload := makeUnitsFromTest(test.content, test.filename)
	c := newCompilerTest(t, testName, test.filename, &payload, config)
	if fill != nil {
		fill(c)
	}
	*fatalIsSkip = true
	harnessutil.SkipUnsupportedCompilerOptions(t, c.options)
	*fatalIsSkip = false
}

func tsrsFillDiags(t *testing.T, row *tsrsDiagsRow, c *compilerTest) {
	files := core.Concatenate(c.tsConfigFiles, core.Concatenate(c.toBeCompiled, c.otherFiles))
	for _, f := range files {
		row.Files = append(row.Files, tsrsFile{f.UnitName, f.Content})
	}
	row.Pretty = c.options.Pretty.IsTrue()
	row.Texts = map[string]string{}
	for _, d := range diagnosticwriter.WrapASTDiagnostics(c.result.Diagnostics) {
		row.Diags = append(row.Diags, tsrsToJSON(d, row.Texts))
	}
	// The error baseline leaves out content-mapped files and their diagnostics, as verifyDiagnostics does.
	diagnostics := c.result.Diagnostics
	if contentMapped := c.contentMappedFileNames(); len(contentMapped) > 0 {
		files = core.Filter(files, func(f *harnessutil.TestFile) bool { return !contentMapped[f.UnitName] })
		diagnostics = core.Filter(diagnostics, func(d *ast.Diagnostic) bool {
			return d.File() == nil || !contentMapped[d.File().FileName().AsString()]
		})
	}
	if len(diagnostics) > 0 {
		row.Baseline = tsbaseline.GetErrorBaseline(t, files, diagnosticwriter.WrapASTDiagnostics(diagnostics), diagnosticwriter.CompareASTDiagnostics, row.Pretty)
	}
}

// tsrsOrderedWriter writes each test file's rows once every earlier file's rows are written, so the output follows
// enumeration order whatever order the parallel subtests finish in.
type tsrsOrderedWriter struct {
	mu    sync.Mutex
	w     *bufio.Writer
	rows  [][]any
	done  []bool
	next  int
	err   error
	count int
}

func (o *tsrsOrderedWriter) finish(i int, rows []any) {
	o.mu.Lock()
	defer o.mu.Unlock()
	o.rows[i], o.done[i] = rows, true
	for o.next < len(o.done) && o.done[o.next] {
		for _, row := range o.rows[o.next] {
			b, err := json.Marshal(row)
			if err == nil {
				b = append(b, '\n')
				_, err = o.w.Write(b)
			}
			o.err = errors.Join(o.err, err)
			o.count++
		}
		o.rows[o.next] = nil
		o.next++
	}
}

func TestTsrsOracle(t *testing.T) {
	mode := os.Getenv("TSRS_ORACLE_MODE")
	if mode == "" {
		t.Skip("set TSRS_ORACLE_MODE; run tools/oracle/testrunner/run.mjs")
	}
	if mode != "names" && mode != "diags" {
		t.Fatalf("TSRS_ORACLE_MODE must be names or diags, not %q", mode)
	}
	out := os.Getenv("TSRS_ORACLE_OUT")
	if out == "" {
		t.Fatal("TSRS_ORACLE_OUT is not set")
	}
	var filter *regexp.Regexp
	if f := os.Getenv("TSRS_ORACLE_FILTER"); f != "" {
		filter = regexp.MustCompile(f)
	}

	type testFile struct {
		suite, path string
	}
	var tests []testFile
	for _, testType := range []CompilerTestType{TestTypeRegression, TestTypeConformance} {
		runner := NewCompilerBaselineRunner(testType)
		for _, path := range runner.EnumerateTestFiles() {
			if filter == nil || filter.MatchString(tspath.GetBaseFileName(path)) {
				tests = append(tests, testFile{runner.testSuitName, path})
			}
		}
	}

	// The output is written to a temporary name and renamed at the end, so an interrupted run leaves no file that
	// could pass for a complete one.
	tmp := out + ".tmp"
	file, err := os.Create(tmp)
	if err != nil {
		t.Fatal(err)
	}
	writer := &tsrsOrderedWriter{w: bufio.NewWriterSize(file, 1<<20), rows: make([][]any, len(tests)), done: make([]bool, len(tests))}

	t.Run("run", func(t *testing.T) {
		for i, tf := range tests {
			t.Run(strconv.Itoa(i), func(t *testing.T) {
				t.Parallel()
				basename := tspath.GetBaseFileName(tf.path)
				var rows []any
				defer func() { writer.finish(i, rows) }()
				if slices.Contains(skippedTests, basename) {
					if mode == "names" {
						rows = append(rows, &tsrsNamesRow{Suite: tf.suite, File: basename, Skipped: true})
					}
					return
				}
				var test *compilerFileBasedTest
				if pending := tsrsSubtest(t, "config", func(t *testing.T, _ *bool) {
					test = getCompilerFileBasedTest(t, tf.path)
				}); pending != nil {
					// A file whose configurations cannot be read has no variants, so any outcome is a harness error.
					pending.Outcome = "error"
					if mode == "names" {
						rows = append(rows, &tsrsNamesRow{Suite: tf.suite, File: basename, Pending: pending})
					} else {
						rows = append(rows, &tsrsDiagsRow{Suite: tf.suite, Name: basename, Pending: pending})
					}
					return
				}
				configs := test.configurations
				if len(configs) == 0 {
					configs = []*harnessutil.NamedTestConfiguration{nil}
				}
				namesRow := &tsrsNamesRow{Suite: tf.suite, File: basename}
				for j, config := range configs {
					testName := basename
					if config != nil && config.Name != "" {
						testName += " " + config.Name
					}
					var configuredName string
					var diagsRow *tsrsDiagsRow
					pending := tsrsSubtest(t, strconv.Itoa(j), func(t *testing.T, fatalIsSkip *bool) {
						tsrsRunVariant(t, fatalIsSkip, test, testName, config, func(c *compilerTest) {
							configuredName = c.configuredName
							if mode == "diags" {
								diagsRow = &tsrsDiagsRow{Suite: tf.suite, Name: c.configuredName}
								tsrsFillDiags(t, diagsRow, c)
							}
						})
					})
					if configuredName == "" {
						// newCompilerTest did not return, so derive the name the way it does.
						configuredName = basename
						if config != nil && config.Name != "" {
							extname := tspath.GetAnyExtensionFromPath(basename, nil, tspath.CaseSensitive)
							configuredName = fmt.Sprintf("%s(%s)%s", basename[:len(basename)-len(extname)], config.Name, extname)
						}
					}
					if mode == "names" {
						namesRow.Variants = append(namesRow.Variants, &tsrsVariant{Name: configuredName, Pending: pending})
						continue
					}
					if diagsRow == nil {
						diagsRow = &tsrsDiagsRow{Suite: tf.suite, Name: configuredName}
					}
					diagsRow.Pending = pending
					rows = append(rows, diagsRow)
				}
				if mode == "names" {
					rows = append(rows, namesRow)
				}
			})
		}
	})

	err = errors.Join(writer.err, writer.w.Flush(), file.Close())
	if err == nil && writer.next != len(tests) {
		err = fmt.Errorf("wrote %d of %d test files", writer.next, len(tests))
	}
	if err != nil {
		t.Fatal(err)
	}
	if err := os.Rename(tmp, out); err != nil {
		t.Fatal(err)
	}
	t.Logf("wrote %d rows for %d test files to %s", writer.count, len(tests), out)
}
