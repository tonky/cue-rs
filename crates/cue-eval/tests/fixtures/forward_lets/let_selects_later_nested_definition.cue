out: {
	let J = #jobs.ci
	s: J.lint.name
	t: J.test.name
	#jobs: ci: {
		lint: name: "lint"
		test: name: "test"
	}
}
