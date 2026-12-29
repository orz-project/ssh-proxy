//! Parse command prompts without executing a shell or escaping Windows paths.

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Input {
    Exit,
    Arguments(Vec<String>),
}

pub(crate) fn parse(line: &str) -> Result<Option<Input>, &'static str> {
    let mut arguments = split(line)?;
    if arguments.is_empty() {
        return Ok(None);
    }
    if arguments[0].eq_ignore_ascii_case("ssh-proxy")
        || arguments[0].eq_ignore_ascii_case("ssh-proxy.exe")
    {
        arguments.remove(0);
    }
    if arguments.len() == 1
        && (arguments[0].eq_ignore_ascii_case("exit") || arguments[0].eq_ignore_ascii_case("quit"))
    {
        return Ok(Some(Input::Exit));
    }
    if arguments
        .first()
        .is_some_and(|argument| argument.eq_ignore_ascii_case("help"))
    {
        arguments.remove(0);
        arguments.push("--help".to_owned());
    }
    Ok(Some(Input::Arguments(arguments)))
}

fn split(line: &str) -> Result<Vec<String>, &'static str> {
    let mut arguments = Vec::new();
    let mut argument = String::new();
    let mut quote = None;
    let mut active = false;
    for character in line.chars() {
        if let Some(delimiter) = quote {
            if character == delimiter {
                quote = None;
            } else {
                argument.push(character);
            }
        } else if matches!(character, '\'' | '"') {
            quote = Some(character);
            active = true;
        } else if character.is_whitespace() {
            if active {
                arguments.push(std::mem::take(&mut argument));
                active = false;
            }
        } else {
            argument.push(character);
            active = true;
        }
    }
    if quote.is_some() {
        return Err("UNCLOSED_QUOTE");
    }
    if active {
        arguments.push(argument);
    }
    Ok(arguments)
}
