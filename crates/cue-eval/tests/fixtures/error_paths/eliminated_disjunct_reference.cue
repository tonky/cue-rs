// Reduced from odoo's pipeline (enact ISSUES C15): a component's list conflicts with the
// default it narrows, `#jobs` iterates the components, and the job name disjunct read
// through it is eliminated, so the stage's select fails on its other disjunct. cue names
// the list, not the select.
pipeline: workflows: ci: stages: [{select: ["lint"]}]
pipeline: #Pipeline & {
	components: {
		for n in ["a"] {
			(n): {
				scope: tests: ["x", "y", "z"]
				jobs: lint: 1
			}
		}
		a: scope: tests: ["x", "y"]
	}
}
#Selector: {component: string}
#Filter: string | #Selector
#Workflow: stages?: [...{select?: [...#Filter]}]
#Pipeline: {
	components?: [string]: {...}
	#jobs: {
		for _, c in components for k, v in c {
			if k == "jobs" for n, _ in v {(n): n}
		}
	}
	#jobName: or([for k, _ in #jobs {k}])
	workflows?: [string]: #Workflow & {
		stages?: [...{
			select?: [...(#jobName | #Selector)]
			...
		}]
		...
	}
}
