let J = #jobs
names: [for k, v in J {"\(k)=\(v.cmd)"}]
#jobs: {
	lint: cmd: "make lint"
	test: cmd: "make test"
}
