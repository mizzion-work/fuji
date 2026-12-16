//! Bitbucket provider.
//!
//! TODO(m5): real implementation. Until then every call returns
//! [`Error::Unsupported`].

use crate::auth::Credentials;
use crate::*;

pub struct Bitbucket {
    repo: RemoteRepo,
    #[allow(dead_code)]
    creds: Credentials,
}

impl Bitbucket {
    pub fn new(repo: RemoteRepo, creds: Credentials) -> Self {
        Bitbucket { repo, creds }
    }
}

impl Forge for Bitbucket {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Bitbucket
    }
    fn repo(&self) -> &RemoteRepo {
        &self.repo
    }
    fn current_user(&self) -> Result<User> {
        Err(Error::Unsupported("current_user"))
    }
    fn list(&self, _filter: PrFilter, _limit: usize) -> Result<Vec<PullRequest>> {
        Err(Error::Unsupported("list"))
    }
    fn detail(&self, _number: u64) -> Result<PullRequestDetail> {
        Err(Error::Unsupported("detail"))
    }
    fn comments(&self, _number: u64) -> Result<Vec<Comment>> {
        Err(Error::Unsupported("comments"))
    }
    fn review_threads(&self, _number: u64) -> Result<Vec<ReviewThread>> {
        Err(Error::Unsupported("review_threads"))
    }
    fn add_comment(&self, _number: u64, _body: &str) -> Result<Comment> {
        Err(Error::Unsupported("add_comment"))
    }
    fn reply_to_thread(&self, _number: u64, _thread_id: &str, _body: &str) -> Result<Comment> {
        Err(Error::Unsupported("reply_to_thread"))
    }
    fn set_thread_resolved(&self, _number: u64, _thread_id: &str, _resolved: bool) -> Result<()> {
        Err(Error::Unsupported("set_thread_resolved"))
    }
    fn submit_review(
        &self,
        _number: u64,
        _event: ReviewEvent,
        _body: &str,
        _comments: &[NewLineComment],
    ) -> Result<()> {
        Err(Error::Unsupported("submit_review"))
    }
    fn merge(&self, _number: u64, _method: MergeMethod, _delete_branch: bool) -> Result<()> {
        Err(Error::Unsupported("merge"))
    }
    fn create(
        &self,
        _title: &str,
        _body: &str,
        _head: &str,
        _base: &str,
        _draft: bool,
    ) -> Result<PullRequest> {
        Err(Error::Unsupported("create"))
    }
    fn fetch_spec(&self, pr: &PullRequest) -> FetchSpec {
        FetchSpec {
            remote: self.repo.remote.clone(),
            refspec: format!("refs/pull/{}/head", pr.number),
            local_ref: format!("refs/remotes/{}/pr/{}", self.repo.remote, pr.number),
        }
    }
}
