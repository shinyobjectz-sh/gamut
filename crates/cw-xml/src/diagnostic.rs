use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Severity {
    Warning,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub message: String,
    pub context: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DiagnosticReport {
    pub diagnostics: Vec<Diagnostic>,
}

impl DiagnosticReport {
    pub fn error(&mut self, message: impl Into<String>, context: impl Into<Option<String>>) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Error,
            message: message.into(),
            context: context.into(),
        });
    }

    pub fn warning(&mut self, message: impl Into<String>, context: impl Into<Option<String>>) {
        self.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            message: message.into(),
            context: context.into(),
        });
    }

    pub fn has_errors(&self) -> bool {
        self.error_count() > 0
    }

    pub fn error_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Error)
            .count()
    }

    pub fn warning_count(&self) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == Severity::Warning)
            .count()
    }
}

impl std::fmt::Display for DiagnosticReport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.diagnostics.is_empty() {
            writeln!(f, "No validation issues.")?;
            return Ok(());
        }

        for diagnostic in &self.diagnostics {
            let label = match diagnostic.severity {
                Severity::Warning => "warning",
                Severity::Error => "error",
            };
            match &diagnostic.context {
                Some(context) => writeln!(f, "{label}: {} ({context})", diagnostic.message)?,
                None => writeln!(f, "{label}: {}", diagnostic.message)?,
            }
        }
        Ok(())
    }
}
