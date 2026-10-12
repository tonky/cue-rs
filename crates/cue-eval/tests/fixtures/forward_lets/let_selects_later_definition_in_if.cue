let J = #jobs
if J.lint.enabled {
	s: J.lint.cmd
}
#jobs: lint: {enabled: true, cmd: "make lint"}
