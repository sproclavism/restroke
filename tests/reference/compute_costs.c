/* Reads strokes from gen_strokes.py output on stdin and prints the
 * stroke_compare() cost for every ordered pair: "i j cost". */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include "stroke.h"

#define MAXS 64
#define MAXP 512

int main(void) {
	static char line[1 << 16];
	stroke_t *s[MAXS];
	int count = 0;
	while (fgets(line, sizeof line, stdin)) {
		double xs[MAXP], ys[MAXP];
		int n = 0;
		char *tok = strtok(line, " \n"); /* name */
		while ((tok = strtok(NULL, " \n"))) {
			if (sscanf(tok, "%lf,%lf", &xs[n], &ys[n]) == 2) n++;
		}
		s[count] = stroke_alloc(n);
		for (int i = 0; i < n; i++) stroke_add_point(s[count], xs[i], ys[i]);
		stroke_finish(s[count]);
		count++;
	}
	for (int i = 0; i < count; i++)
		for (int j = 0; j < count; j++)
			printf("%d %d %.17g\n", i, j, stroke_compare(s[i], s[j], NULL, NULL));
	return 0;
}
