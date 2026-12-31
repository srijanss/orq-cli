//! A command line an agent asks to run, read as a shell reads it: into its single commands, so each of them is
//! decided by the rules. What orq cannot read for certain is refused, with what to do instead.

/// One word of a command.
#[derive(Debug, Default, Clone)]
pub(crate) struct Word {
    /// As written, quotes included.
    raw: String,
    /// As the command gets it, but for its patterns and a leading `~`.
    pub(crate) text: String,
    /// Holds a pattern (`*`, `?`, `[`) the shell replaces with the files it fits.
    pub(crate) pattern: bool,
    /// Begins with a `~` the shell replaces with a home folder.
    pub(crate) home: bool,
    /// Holds a brace outside quotes.
    braces: bool,
}

/// One command of a line, without its redirections.
#[derive(Debug)]
pub(crate) struct Part {
    pub(crate) words: Vec<Word>,
    /// Whether the next command runs in the same shell, after this one.
    pub(crate) then: bool,
}

impl Part {
    /// The command as written.
    pub(crate) fn raw(&self) -> String {
        let words: Vec<&str> = self.words.iter().map(|word| word.raw.as_str()).collect();
        words.join(" ")
    }

    /// The command as it runs: a rule must hold for this too, or quotes would hide a word from it.
    pub(crate) fn text(&self) -> String {
        let words: Vec<&str> = self.words.iter().map(|word| word.text.as_str()).collect();
        words.join(" ")
    }
}

const SUBSTITUTION: &str =
    "it uses a variable or the output of another command: run that command first and write its result out";
/// The shell joins the lines before it reads them, so a `$` at the end of one can expand the next.
const JOINED_LINES: &str = "it goes on after a backslash at a line's end: write it on one line";
const TO_A_FILE: &str =
    "it writes to a file or reads one through a redirection: write files with an edit, and name a file to read";

/// Reads a command line.
struct Reader<'a> {
    rest: std::iter::Peekable<std::str::Chars<'a>>,
    parts: Vec<Part>,
    words: Vec<Word>,
    word: Word,
    /// Whether a word has begun: `''` is one too.
    begun: bool,
    quoted: bool,
}

/// The single commands of `line`, or why it cannot be run.
pub(crate) fn parts(line: &str) -> Result<Vec<Part>, String> {
    let mut reader = Reader {
        rest: line.chars().peekable(),
        parts: Vec::new(),
        words: Vec::new(),
        word: Word::default(),
        begun: false,
        quoted: false,
    };
    reader.read()?;
    if reader.parts.is_empty() {
        return Err("it names no command".to_string());
    }
    Ok(reader.parts)
}

impl Reader<'_> {
    fn read(&mut self) -> Result<(), String> {
        while let Some(c) = self.rest.next() {
            match c {
                ' ' | '\t' => self.end_word(),
                '\n' | ';' => self.end_part(true)?,
                '&' if self.rest.peek() == Some(&'>') => {
                    self.end_word();
                    self.rest.next();
                    self.redirection(false)?;
                }
                '&' => {
                    let both = self.rest.next_if_eq(&'&').is_some();
                    self.end_part(both)?;
                }
                '|' => {
                    if self.rest.next_if_eq(&'|').is_none() {
                        self.rest.next_if_eq(&'&');
                    }
                    self.end_part(false)?;
                }
                '>' | '<' => {
                    // A number right before it is the stream it redirects, not a word.
                    if self.begun
                        && !self.quoted
                        && self.word.text.chars().all(|c| c.is_ascii_digit())
                    {
                        self.word = Word::default();
                        self.begun = false;
                    }
                    self.end_word();
                    self.redirection(c == '<')?;
                }
                '\'' => {
                    self.begin(c);
                    self.quoted = true;
                    loop {
                        let c = self.rest.next().ok_or("a quote in it is not closed")?;
                        self.word.raw.push(c);
                        if c == '\'' {
                            break;
                        }
                        self.word.text.push(c);
                    }
                }
                '"' => self.double_quoted()?,
                '\\' => match self.rest.next() {
                    Some('\n') => return Err(JOINED_LINES.to_string()),
                    Some(c) => {
                        self.begin('\\');
                        self.word.raw.push(c);
                        self.word.text.push(c);
                        self.quoted = true;
                    }
                    None => return Err("it ends in a backslash".to_string()),
                },
                '`' => return Err(SUBSTITUTION.to_string()),
                '$' if self.expands(true) => return Err(SUBSTITUTION.to_string()),
                '(' | ')' => return Err(
                    "it uses parentheses outside quotes: quote them, or run each command by itself"
                        .to_string(),
                ),
                '#' if !self.begun => {
                    return Err("it holds a comment: leave the comment out".to_string())
                }
                c if c.is_control() => {
                    return Err("it holds a control character".to_string());
                }
                c => {
                    if c == '~' && !self.begun {
                        self.word.home = true;
                    }
                    self.word.pattern |= matches!(c, '*' | '?' | '[');
                    self.word.braces |= c == '{';
                    self.begin(c);
                    self.word.text.push(c);
                }
            }
        }
        self.end_part(false)
    }

    /// Takes `c` as the next of the word as written.
    fn begin(&mut self, c: char) {
        self.begun = true;
        self.word.raw.push(c);
    }

    /// Whether the `$` just read begins something the shell replaces, and not a pattern's end.
    fn expands(&mut self, outside_quotes: bool) -> bool {
        self.rest.peek().is_some_and(|&next| {
            next.is_ascii_alphanumeric()
                || "_{([@*#?!$-".contains(next)
                || (outside_quotes && "'\"".contains(next))
        })
    }

    fn double_quoted(&mut self) -> Result<(), String> {
        self.begin('"');
        self.quoted = true;
        loop {
            let c = self.rest.next().ok_or("a quote in it is not closed")?;
            self.word.raw.push(c);
            match c {
                '"' => return Ok(()),
                '`' => return Err(SUBSTITUTION.to_string()),
                '$' if self.expands(false) => return Err(SUBSTITUTION.to_string()),
                '\\' => {
                    let c = self.rest.next().ok_or("a quote in it is not closed")?;
                    self.word.raw.push(c);
                    match c {
                        '\n' => return Err(JOINED_LINES.to_string()),
                        '"' | '\\' | '$' | '`' => self.word.text.push(c),
                        c => self.word.text.extend(['\\', c]),
                    }
                }
                c => self.word.text.push(c),
            }
        }
    }

    /// Reads where a redirection goes: only to another stream of the command, or to and from nothing.
    fn redirection(&mut self, input: bool) -> Result<(), String> {
        if !input {
            self.rest.next_if_eq(&'>');
            if self.rest.next_if_eq(&'&').is_some() {
                let stream = self.rest.next();
                let ends = self.rest.peek().is_none_or(|c| " \t\n;|&".contains(*c));
                return match stream {
                    Some('1' | '2') if ends => Ok(()),
                    _ => Err(TO_A_FILE.to_string()),
                };
            }
        }
        while self.rest.next_if(|c| " \t".contains(*c)).is_some() {}
        let mut target = String::new();
        while let Some(c) = self.rest.next_if(|c| !" \t\n;|&<>".contains(*c)) {
            target.push(c);
        }
        if target == "/dev/null" {
            Ok(())
        } else {
            Err(TO_A_FILE.to_string())
        }
    }

    fn end_word(&mut self) {
        if std::mem::take(&mut self.begun) {
            self.words.push(std::mem::take(&mut self.word));
        }
        self.word = Word::default();
        self.quoted = false;
    }

    fn end_part(&mut self, then: bool) -> Result<(), String> {
        self.end_word();
        let words = std::mem::take(&mut self.words);
        // The shell makes several words of these.
        let list =
            |word: &Word| word.braces && (word.text.contains(',') || word.text.contains(".."));
        if words.iter().any(list) {
            return Err("it uses a list in braces: write each word out".to_string());
        }
        if !words.is_empty() {
            self.parts.push(Part { words, then });
        }
        Ok(())
    }
}
