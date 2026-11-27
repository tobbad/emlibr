# emlibr -- LaTeX-Dokumentation (deutsch/englisch)
#
#   make            beide PDFs bauen (emlibr.pdf, emlibr_en.pdf)
#   make de | en    nur eine Sprache
#   make view       deutsches PDF anzeigen (view-en: englisches)
#   make clean      Zwischendateien löschen
#   make distclean  zusätzlich die PDFs löschen
#
# Benötigt: pdflatex, bibtex, makeindex, minted + pygmentize (-shell-escape).

LATEX    ?= pdflatex
BIBTEX   ?= bibtex
MKINDEX  ?= makeindex
VIEWER   ?= xdg-open
FLAGS    := -shell-escape -interaction=nonstopmode -halt-on-error -file-line-error

COMMON   := ol-softwaremanual.cls biblio/database.bib $(wildcard pic/*)
MODULES  := intro common cycle buffer buffer_pool state gpio stateled xpad serial msc defaults demo
SRC_DE   := main.tex emlibr.tex $(addsuffix .tex,$(MODULES))
SRC_EN   := main_en.tex emlibr_en.tex $(addsuffix _en.tex,$(MODULES))

.PHONY: all de en view view-en clean distclean

all: de en
de: emlibr.pdf
en: emlibr_en.pdf

# $(call build,<Haupt-.tex>,<Jobname>)
define build
	@echo "==> $(2).pdf"
	@$(LATEX) $(FLAGS) -jobname=$(2) $(1) >/dev/null || { grep -A5 -E '^(.*:[0-9]+:|!)' $(2).log | head -40; exit 1; }
	@$(BIBTEX) $(2) >/dev/null || { cat $(2).blg; exit 1; }
	@$(MKINDEX) -q $(2).idx
	@$(LATEX) $(FLAGS) -jobname=$(2) $(1) >/dev/null
	@$(LATEX) $(FLAGS) -jobname=$(2) $(1) >/dev/null || { grep -A5 -E '^(.*:[0-9]+:|!)' $(2).log | head -40; exit 1; }
	@grep -E 'LaTeX Warning: (Reference|Citation).*undefined' $(2).log || true
endef

emlibr.pdf: $(SRC_DE) $(COMMON)
	$(call build,main.tex,emlibr)

emlibr_en.pdf: $(SRC_EN) $(COMMON)
	$(call build,main_en.tex,emlibr_en)

view: emlibr.pdf
	$(VIEWER) $< >/dev/null 2>&1 &

view-en: emlibr_en.pdf
	$(VIEWER) $< >/dev/null 2>&1 &

clean:
	rm -rf _minted* *.aux *.bbl *.blg *.idx *.ilg *.ind *.log *.lol *.out *.toc *.fls *.fdb_latexmk

distclean: clean
	rm -f emlibr.pdf emlibr_en.pdf
