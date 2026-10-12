let J = #jobs
msg: "run \(J.lint.cmd) then \(J["test"].cmd)"
#jobs: {
	lint: cmd: "make lint"
	test: cmd: "make test"
}
