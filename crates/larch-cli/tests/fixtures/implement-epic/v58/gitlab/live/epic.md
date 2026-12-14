Plan.

<!-- implement-epic:plan:begin -->
| Step | Status | Issue | Blocked by | What |
|---|---|---|---|---|
| b102 | Todo | g/lib#102 | - | Base leaks |
| p101 | Todo | g/app#101 | - | Decide finding 2 |
| s1 | Done | g/lib#2 | - | Base |
| s2 | Doing | g/app#3 | s1 | Leaf g/app#3 |
| s3 | Doing | g/lib#4 | s1 | Leaf g/lib#4 |
| s4 | Doing | g/app#5 | s1 | Leaf g/app#5 |
| r1 | Doing | g/app#6 | - | Leaf g/app#6 |
| p1 | Todo | g/app#9 | - | Leaf g/app#9 |
<!-- implement-epic:plan:end -->
<!-- implement-epic:state:begin -->
```state.tsv
step	kind	issue	blocked_by	merge_after	state	mr	head	review	rounds	blocking	other	capped	red_after	note
b102	issue	g/lib#102	-	-	todo	-	-	-	0	0	0	0	0	-
p101	person	g/app#101	-	-	todo	-	-	-	0	0	0	0	0	-
s1	issue	g/lib#2	-	-	done	g/lib!11	a1a1a1a	agreed	1	1	0	0	0	-
s2	issue	g/app#3	s1	-	review	g/app!12	b2b2b2b	disputed	2	2	1	1	0	-
s3	issue	g/lib#4	s1	-	agreed	g/lib!13	c3c3c3c	agreed	1	1	0	0	0	-
s4	issue	g/app#5	s1	-	agreed	g/app!14,g/lib!15	d4d4d4d,e5e5e5e	agreed	1	1	0	0	0	-
r1	reformat	g/app#6	-	-	agreed	g/app!103	c0ffee1	agreed	0	0	0	0	0	-
p1	person	g/app#9	-	-	todo	-	-	-	0	0	0	0	0	-
```

```waiting.tsv
kind	ref	holds	since	why
person	p1	-	2026-12-14T20:16:25Z	sign the release
person	p101	s2	2026-12-14T20:16:25Z	Decide finding 2
```

```found.tsv
issue	step	bug_of
g/app#101	s2	-
g/lib#102	s2	s1
```

```moved.tsv
issue	to
```
<!-- implement-epic:state:end -->
<!-- implement-epic:continuation:begin -->
#### Where the run stands
Session 1 ended.
#### First
none.
#### Instructions
none.
<!-- implement-epic:continuation:end -->

## Exit
- all closed
