use crate::{
    error::ApiError,
    services::auth::{hash_password, verify_password},
};
use serde::{Deserialize, Serialize};

pub const AVAILABLE_QUESTIONS: &[&str] = &[
    "What is your girlfriend's secret nickname that only you know?",
    "What is Shreya's (mother/crush/girlfriend) favorite food that you made for her?",
    "What is your mother's maiden name?",
    "What was the name of your first pet?",
    "What city were you born in?",
    "What is your favorite movie?",
    "What was your childhood nickname?",
    "What is the name of your first school?",
    "What is your father's middle name?",
    "What was the make of your first car?",
    "What is your favorite book?",
    "What street did you grow up on?",
    "What was the first gift you gave your girlfriend?",
];

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct QuestionAnswer {
    pub question: String,
    pub answer: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StoredQuestion {
    pub question: String,
    #[serde(rename = "answerHash")]
    pub answer_hash: String,
}

pub async fn hash_answers(answers: Vec<QuestionAnswer>) -> Result<Vec<StoredQuestion>, ApiError> {
    if !(2..=5).contains(&answers.len()) {
        return Err(ApiError::bad_request(
            "Provide the required number of security questions",
        ));
    }
    let mut questions = std::collections::HashSet::new();
    let mut output = Vec::with_capacity(answers.len());
    for answer in answers {
        let question = answer.question.trim().to_owned();
        let normalized = normalize(&answer.answer);
        if question.is_empty()
            || normalized.chars().count() < 2
            || !AVAILABLE_QUESTIONS.contains(&question.as_str())
            || !questions.insert(question.clone())
        {
            return Err(ApiError::bad_request(
                "Security question/answer is invalid or duplicated",
            ));
        }
        output.push(StoredQuestion {
            question,
            answer_hash: hash_password(normalized).await?,
        });
    }
    Ok(output)
}

pub async fn verify_answers(
    provided: Vec<QuestionAnswer>,
    stored: Vec<StoredQuestion>,
) -> Result<(), ApiError> {
    if provided.len() != stored.len() {
        return Err(ApiError::unauthorized("Number of answers does not match"));
    }
    let expected: std::collections::HashMap<_, _> = stored
        .into_iter()
        .map(|row| (row.question, row.answer_hash))
        .collect();
    let mut seen = std::collections::HashSet::new();
    for answer in provided {
        if !seen.insert(answer.question.clone()) {
            return Err(ApiError::unauthorized(
                "Duplicate security question provided",
            ));
        }
        let hash = expected
            .get(&answer.question)
            .ok_or_else(|| ApiError::unauthorized("Unknown security question"))?;
        if !verify_password(normalize(&answer.answer), hash.clone()).await? {
            return Err(ApiError::unauthorized("One or more answers are incorrect"));
        }
    }
    if seen.len() != expected.len() {
        return Err(ApiError::unauthorized(
            "Incomplete security questions answered",
        ));
    }
    Ok(())
}

fn normalize(answer: &str) -> String {
    answer
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{AVAILABLE_QUESTIONS, QuestionAnswer, hash_answers, normalize, verify_answers};

    #[test]
    fn answer_normalization_collapses_spacing_and_case() {
        assert_eq!(normalize("  Blue\t SKY  "), "blue sky");
    }

    #[tokio::test]
    async fn answers_validate_questions_and_verify_after_normalization() {
        let stored = hash_answers(vec![
            QuestionAnswer {
                question: AVAILABLE_QUESTIONS[0].into(),
                answer: "  Blue\tSky ".into(),
            },
            QuestionAnswer {
                question: AVAILABLE_QUESTIONS[1].into(),
                answer: "Saffron Rice".into(),
            },
        ])
        .await
        .unwrap();

        verify_answers(
            vec![
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[1].into(),
                    answer: " saffron   RICE ".into(),
                },
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[0].into(),
                    answer: "blue sky".into(),
                },
            ],
            stored.clone(),
        )
        .await
        .unwrap();

        assert!(
            verify_answers(
                vec![
                    QuestionAnswer {
                        question: AVAILABLE_QUESTIONS[0].into(),
                        answer: "wrong".into()
                    },
                    QuestionAnswer {
                        question: AVAILABLE_QUESTIONS[1].into(),
                        answer: "saffron rice".into()
                    },
                ],
                stored,
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn answer_setup_rejects_unknown_duplicate_and_too_short_inputs() {
        for answers in [
            vec![
                QuestionAnswer {
                    question: "Unknown question".into(),
                    answer: "valid answer".into(),
                },
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[1].into(),
                    answer: "valid answer".into(),
                },
            ],
            vec![
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[0].into(),
                    answer: "valid answer".into(),
                },
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[0].into(),
                    answer: "another answer".into(),
                },
            ],
            vec![
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[0].into(),
                    answer: "x".into(),
                },
                QuestionAnswer {
                    question: AVAILABLE_QUESTIONS[1].into(),
                    answer: "valid answer".into(),
                },
            ],
        ] {
            assert!(hash_answers(answers).await.is_err());
        }
        assert!(hash_answers(vec![]).await.is_err());
    }
}
