//! The words that change with what the content is. A course has classes; a series has episodes.
//! Everything that names them in the interface goes through here, so a person who keeps series,
//! anime or documentaries in the app never reads "clase" for an episode.

use crate::models::CourseCard;
use crate::ui::widgets::plural;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Vocab {
    series: bool,
}

impl Vocab {
    pub fn of(card: &CourseCard) -> Self {
        Self { series: card.is_series() }
    }

    pub fn course() -> Self {
        Self { series: false }
    }

    pub fn series() -> Self {
        Self { series: true }
    }

    pub fn is_series(self) -> bool {
        self.series
    }

    /// "1 clase", "12 episodios".
    pub fn count(self, n: i64) -> String {
        if self.series {
            plural(n, "episodio", "episodios")
        } else {
            plural(n, "clase", "clases")
        }
    }

    /// "Clases" / "Episodios" (headings and tabs).
    pub fn tab(self) -> &'static str {
        if self.series {
            "Episodios"
        } else {
            "Clases"
        }
    }

    /// "Primera clase: " / "Primer episodio: ".
    pub fn first(self) -> &'static str {
        if self.series {
            "Primer episodio"
        } else {
            "Primera clase"
        }
    }

    pub fn next(self) -> &'static str {
        if self.series {
            "Siguiente episodio"
        } else {
            "Siguiente clase"
        }
    }

    pub fn previous(self) -> &'static str {
        if self.series {
            "Episodio anterior"
        } else {
            "Clase anterior"
        }
    }

    pub fn last_reached(self) -> &'static str {
        if self.series {
            "Llegaste al último episodio"
        } else {
            "Llegaste a la última clase"
        }
    }

    pub fn unfinished_left(self) -> &'static str {
        if self.series {
            "Aún tienes episodios sin ver en esta serie."
        } else {
            "Aún tienes clases sin terminar en este curso."
        }
    }

    pub fn not_found(self) -> &'static str {
        if self.series {
            "No encontramos este episodio"
        } else {
            "No encontramos esta clase"
        }
    }

    pub fn looking_for(self) -> &'static str {
        if self.series {
            "Buscando el episodio…"
        } else {
            "Buscando la clase…"
        }
    }

    pub fn cannot_play(self) -> &'static str {
        if self.series {
            "No se pudo reproducir este episodio"
        } else {
            "No se pudo reproducir esta clase"
        }
    }

    pub fn empty(self) -> &'static str {
        if self.series {
            "Esta serie todavía no tiene episodios."
        } else {
            "Este curso todavía no tiene clases."
        }
    }

    /// "3 de 12 vistas" / "3 de 12 vistos".
    pub fn seen(self, done: usize, total: usize) -> String {
        format!("{done} de {total} {}", if self.series { "vistos" } else { "vistas" })
    }

    /// "Volver al curso" / "Volver a la serie".
    pub fn back_to(self) -> &'static str {
        if self.series {
            "Volver a la serie"
        } else {
            "Volver al curso"
        }
    }

    /// "¡Terminaste el curso!" / "¡Terminaste la serie!".
    pub fn finished(self) -> &'static str {
        if self.series {
            "¡Terminaste la serie!"
        } else {
            "¡Terminaste el curso!"
        }
    }

    /// "Ver el curso" / "Ver la serie".
    pub fn see(self) -> &'static str {
        if self.series {
            "Ver la serie"
        } else {
            "Ver el curso"
        }
    }

    /// "Ver curso" / "Ver serie" (compact).
    pub fn see_short(self) -> &'static str {
        if self.series {
            "Ver serie"
        } else {
            "Ver curso"
        }
    }

    pub fn marked_seen(self) -> &'static str {
        if self.series {
            "Serie marcada como vista."
        } else {
            "Curso marcado como visto."
        }
    }

    pub fn progress_reset(self) -> &'static str {
        if self.series {
            "Progreso de la serie reiniciado."
        } else {
            "Progreso del curso reiniciado."
        }
    }

    pub fn rename_title(self) -> &'static str {
        if self.series {
            "Renombrar serie"
        } else {
            "Renombrar curso"
        }
    }

    /// Search result headings: a library with series says so.
    pub fn courses_group(has_series: bool) -> &'static str {
        if has_series {
            "Cursos y series"
        } else {
            "Cursos"
        }
    }

    pub fn lessons_group(has_series: bool) -> &'static str {
        if has_series {
            "Clases y episodios"
        } else {
            "Clases"
        }
    }

    pub fn search_hint(has_series: bool) -> &'static str {
        if has_series {
            "Busca cursos, series, episodios, materiales o notas"
        } else {
            "Busca cursos, clases, materiales o notas"
        }
    }

    /// How many contents a folder holds: "3 cursos", "1 serie", "5 contenidos" (both kinds).
    pub fn contents(courses: usize, series: usize) -> String {
        let (courses, series) = (courses as i64, series as i64);
        if series == 0 {
            plural(courses, "curso", "cursos")
        } else if series >= courses {
            plural(series, "serie", "series")
        } else {
            plural(courses, "contenido", "contenidos")
        }
    }

    /// What a run over a whole folder found: "2 cursos · 30 clases", "1 serie · 156 episodios";
    /// both kinds together are "contenidos" with "clases y episodios".
    pub fn library_summary(courses: usize, series: usize, lessons: usize) -> String {
        let (courses, series, lessons) = (courses as i64, series as i64, lessons as i64);
        if series == 0 {
            format!("{} · {}", plural(courses, "curso", "cursos"), plural(lessons, "clase", "clases"))
        } else if series >= courses {
            format!("{} · {}", plural(series, "serie", "series"), plural(lessons, "episodio", "episodios"))
        } else {
            format!(
                "{} · {}",
                plural(courses, "contenido", "contenidos"),
                plural(lessons, "clase o episodio", "clases y episodios")
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn courses_have_classes_and_series_have_episodes() {
        let (course, series) = (Vocab::course(), Vocab::series());
        assert_eq!(course.count(1), "1 clase");
        assert_eq!(course.count(3), "3 clases");
        assert_eq!(series.count(1), "1 episodio");
        assert_eq!(series.count(156), "156 episodios");
        assert_eq!(course.first(), "Primera clase");
        assert_eq!(series.first(), "Primer episodio");
        assert_eq!(series.next(), "Siguiente episodio");
        assert_eq!(series.previous(), "Episodio anterior");
        assert_eq!(course.seen(3, 12), "3 de 12 vistas");
        assert_eq!(series.seen(3, 12), "3 de 12 vistos");
        assert_eq!(series.tab(), "Episodios");
        assert_eq!((course.back_to(), series.back_to()), ("Volver al curso", "Volver a la serie"));
        assert_eq!((course.finished(), series.finished()), ("¡Terminaste el curso!", "¡Terminaste la serie!"));
        assert_eq!(series.see(), "Ver la serie");
        assert_eq!(series.see_short(), "Ver serie");
        assert!(series.marked_seen().starts_with("Serie") && series.progress_reset().contains("serie"));
        assert_eq!(Vocab::courses_group(true), "Cursos y series");
        assert_eq!(Vocab::lessons_group(false), "Clases");
        assert!(Vocab::search_hint(true).contains("episodios"));
        assert!(!series.empty().contains("clase") && !series.not_found().contains("clase"));
        assert!(!series.unfinished_left().contains("clase") && !series.last_reached().contains("clase"));
        assert!(!series.cannot_play().contains("clase") && !series.looking_for().contains("clase"));
    }

    #[test]
    fn a_run_over_a_folder_is_described_by_what_it_found() {
        assert_eq!(Vocab::contents(3, 0), "3 cursos");
        assert_eq!(Vocab::contents(1, 1), "1 serie");
        assert_eq!(Vocab::contents(4, 2), "4 contenidos");
        assert_eq!(Vocab::library_summary(2, 0, 30), "2 cursos · 30 clases");
        assert_eq!(Vocab::library_summary(1, 0, 1), "1 curso · 1 clase");
        assert_eq!(Vocab::library_summary(1, 1, 156), "1 serie · 156 episodios");
        assert_eq!(Vocab::library_summary(3, 1, 200), "3 contenidos · 200 clases y episodios");
    }
}
