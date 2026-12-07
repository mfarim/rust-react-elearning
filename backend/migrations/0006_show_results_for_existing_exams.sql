-- Keep showing results for exams created before the "show result" option.
--
-- The backend hides the score of exams with show_result = FALSE, so exams that existed before the
-- option was added are switched on to keep behaving as they did. Teachers can turn it off per exam in the exam form.

UPDATE examinations SET show_result = TRUE WHERE show_result = FALSE;
